//! UI-independent usage, context-window, and runtime status parsers for Claude, Codex, and agy.
//!
//! Zero external dependencies; strict privacy (zero-allocation streaming field-selective scanners,
//! numeric/status fields only).

pub mod agy;
pub mod claude;
pub mod claude_usage_screen;
pub mod codex;
pub mod json;
pub mod time;
pub mod tracker;
pub mod types;

pub use agy::{
    AgyFetchError, DEFAULT_AGY_TIMEOUT, fetch_agy_usage, fetch_agy_usage_with_command,
    parse_agy_usage_json, resolve_agy_bin,
};
pub use claude::{
    ClaudeLaunchSettings, MAX_CLAUDE_SESSION_FILE_BYTES, MAX_STATUSLINE_FILE_BYTES,
    cleanup_stale_temp_settings, cleanup_stale_temp_settings_with, default_claude_sessions_dir,
    default_status_dir, default_temp_settings_dir, format_statusline_command,
    format_windows_command_line, parse_claude_session_file, parse_statusline_json,
    prepare_claude_launch_settings, quote_windows_arg, read_claude_sessions_dir, read_status_dir,
    resolve_miny_status_bin,
};
pub use claude_usage_screen::{
    ClaudeProbeError, ClaudeUsageScreenState, detect_claude_probe_screen_state,
    parse_claude_usage_screen,
};
pub use codex::{
    DEFAULT_TAIL_MAX_BYTES, discover_latest_orca_codex_home, find_latest_rollout,
    read_latest_codex_snapshot, read_rollout_tail, resolve_codex_home,
};
pub use time::{
    format_age_short_tr, format_reset_countdown_tr, format_updated_note_tr, local_tz_offset_secs,
    now_epoch_secs, parse_iso8601_epoch,
};
pub use tracker::{LocalUsageTracker, USAGE_POLL_INTERVAL};
pub use types::{
    AGY_STALE_SECS, AgyGroupKind, AgyGroupQuota, AgyPlanKind, AgyQuotaSnapshot,
    CLAUDE_STALE_SECS, CODEX_STALE_SECS, ClaudeContext, ClaudeQuotaSummary, ClaudeRuntimeStatus,
    ClaudeSessionState, ClaudeSessionUsage, ClaudeStatusSnapshot, CodexSnapshot, QuotaWindow,
    UsageSnapshot, is_timestamp_stale,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        env, fs,
        path::{Path, PathBuf},
        time::{Duration, SystemTime, UNIX_EPOCH},
    };

    fn temp_fixture_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = env::temp_dir().join(format!(
            "ade-usage-test-{tag}-{}-{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).expect("create temp fixture dir");
        dir
    }

    // -------------------------------------------------------------------------
    // Claude statusLine & session status fixture tests
    // -------------------------------------------------------------------------

    #[test]
    fn claude_statusline_full_fixture_parses_quota_context_and_model() {
        let fixture = r#"{
            "updated_at": 1800000050,
            "session_id": "00000000-0000-0000-0000-000000000001",
            "model": {"id": "claude-sonnet-synthetic", "display_name": "Sonnet Synth"},
            "context_window": {
                "total_input_tokens": 120000,
                "total_output_tokens": 3500,
                "context_window_size": 1000000,
                "used_percentage": 12,
                "remaining_percentage": 88
            },
            "exceeds_200k_tokens": false,
            "rate_limits": {
                "five_hour": {"used_percentage": 35, "resets_at": 1800003600},
                "seven_day": {"used_percentage": 20, "resets_at": 1800259200}
            },
            "extra_future_field": {"nested": [1, 2, 3]}
        }"#;
        let snap = parse_statusline_json(fixture, Some(1_800_000_000)).expect("parse full");
        assert_eq!(snap.updated_at_epoch, Some(1_800_000_050));
        assert_eq!(snap.model_display_name.as_deref(), Some("Sonnet Synth"));
        assert_eq!(snap.context.remaining_pct, Some(88));
        assert_eq!(snap.context.used_pct, Some(12));
        assert_eq!(snap.context.context_window_size, Some(1_000_000));
        assert_eq!(snap.context.exceeds_200k_tokens, Some(false));
        assert_eq!(snap.five_hour.as_ref().unwrap().remaining_pct, Some(65));
        assert_eq!(
            snap.five_hour.as_ref().unwrap().resets_at_epoch,
            Some(1_800_003_600)
        );
        assert_eq!(snap.seven_day.as_ref().unwrap().remaining_pct, Some(80));
        assert_eq!(snap.seven_day.as_ref().unwrap().window_minutes, Some(10_080));
    }

    #[test]
    fn claude_statusline_missing_and_null_fields_never_fabricate_values() {
        let fixture = r#"{
            "context_window": {
                "total_input_tokens": 0,
                "context_window_size": 1000000,
                "current_usage": null,
                "used_percentage": null,
                "remaining_percentage": null
            }
        }"#;
        let snap = parse_statusline_json(fixture, Some(1_800_000_000)).expect("parse minimal");
        assert_eq!(snap.context.remaining_pct, None);
        assert_eq!(snap.context.used_pct, None);
        assert_eq!(snap.five_hour, None);
        assert_eq!(snap.seven_day, None);
        assert_eq!(snap.model_display_name, None);
        assert_eq!(snap.updated_at_epoch, Some(1_800_000_000));
    }

    #[test]
    fn claude_statusline_accepts_utilization_alias_and_iso_reset_and_rejects_broken_json() {
        let variant = r#"{
            "context_window": {"used_percentage": 40},
            "rate_limits": {
                "five_hour": {"utilization": 72.4, "resets_at": "2026-12-22T20:20:07Z"}
            }
        }"#;
        let snap = parse_statusline_json(variant, None).expect("parse alias variant");
        assert_eq!(snap.context.remaining_pct, Some(60));
        assert_eq!(snap.five_hour.as_ref().unwrap().remaining_pct, Some(28));
        assert_eq!(
            snap.five_hour.as_ref().unwrap().resets_at_epoch,
            parse_iso8601_epoch("2026-12-22T20:20:07Z")
        );

        assert!(parse_statusline_json("{broken json", None).is_err());
        assert!(parse_statusline_json("[1,2,3]", None).is_err());
    }

    #[test]
    fn claude_session_file_extracts_only_pid_status_and_timestamp_and_enforces_size_cap() {
        let dir = temp_fixture_dir("claude-sessions");
        fs::write(
            dir.join("12345.json"),
            r#"{"pid":12345,"status":"waiting","statusUpdatedAt":1800000123000,"sessionId":"00000000-0000-0000-0000-000000000002","cwd":"C:\\Users\\test\\proj","name":"synth-title","waitingFor":"CANARY_WAIT_DIALOG"}"#,
        )
        .unwrap();
        fs::write(
            dir.join("23456.json"),
            r#"{"pid":23456,"status":"busy","updatedAt":1800000456}"#,
        )
        .unwrap();
        fs::write(
            dir.join("34567.json"),
            r#"{"pid":34567,"status":"idle"}"#,
        )
        .unwrap();
        // Oversized session file (> 256 KiB) MUST be ignored ("veri yok").
        let mut oversized = String::from(r#"{"pid":45678,"status":"waiting","blob":""#);
        oversized.push_str(&"x".repeat(MAX_CLAUDE_SESSION_FILE_BYTES + 1024));
        oversized.push_str("\"}");
        fs::write(dir.join("45678.json"), &oversized).unwrap();
        assert!(parse_claude_session_file(&oversized).is_err());

        // Key file next to session json must NEVER be read as a session!
        fs::write(dir.join("12345.abcd.key"), "DO_NOT_READ_KEY").unwrap();
        fs::write(
            dir.join("not-a-pid.json"),
            r#"{"pid":999,"status":"waiting"}"#,
        )
        .unwrap();

        let states = read_claude_sessions_dir(&dir);
        assert_eq!(states.len(), 3);
        assert_eq!(states[&12345].status, ClaudeRuntimeStatus::Waiting);
        assert_eq!(states[&12345].status_updated_at_epoch, Some(1_800_000_123));
        assert_eq!(states[&23456].status, ClaudeRuntimeStatus::Busy);
        assert_eq!(states[&23456].status_updated_at_epoch, Some(1_800_000_456));
        assert_eq!(states[&34567].status, ClaudeRuntimeStatus::Idle);
        assert!(!states.contains_key(&45678), "oversized session file must yield no data");
        assert!(!states.contains_key(&999));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn claude_launch_settings_never_copies_user_settings_and_handles_spaces_quoting_and_conflicts() {
        let dir = temp_fixture_dir("claude-launch-spaces");
        let program_files_dir = dir.join("Program Files").join("Miny App");
        let user_space_tmp = dir.join("Users").join("Ad Soyad").join("tmp");
        fs::create_dir_all(&program_files_dir).unwrap();
        let fake_helper = program_files_dir.join("miny-status.exe");
        fs::write(&fake_helper, b"fake").unwrap();

        // 1. Helper missing -> returns HelperMissing with args untouched and creates no temp file.
        let missing =
            prepare_claude_launch_settings("s1", None, &user_space_tmp, &["--continue".into()]);
        assert!(matches!(
            missing,
            ClaudeLaunchSettings::HelperMissing { ref args, .. } if args == &["--continue"]
        ));
        assert!(!user_space_tmp.exists());

        // 2. Helper found in path WITH SPACES, temp_dir WITH SPACES -> generates Miny-only JSON
        //    containing ONLY statusLine, quotes helper path properly, quotes --settings path on Windows.
        let applied = prepare_claude_launch_settings(
            "s1",
            Some(&fake_helper),
            &user_space_tmp,
            &["--continue".into()],
        );
        match applied {
            ClaudeLaunchSettings::Applied { args, temp_file } => {
                assert_eq!(args[0], "--continue");
                assert_eq!(args[1], "--settings");
                assert_eq!(PathBuf::from(&args[2]), temp_file);
                assert!(args[2].contains("Ad Soyad"));

                // Verify Win32 command-line quoting preserves the spaced --settings path cleanly.
                let cmdline = format_windows_command_line(
                    r"C:\Program Files\Anthropic\claude.exe",
                    &args,
                );
                assert!(cmdline.starts_with(r#""C:\Program Files\Anthropic\claude.exe" --continue --settings ""#));
                assert!(cmdline.contains("Ad Soyad"));
                assert!(cmdline.ends_with('"'));

                // Verify temp file contains ONLY `statusLine` and quotes the spaced helper path.
                let raw = fs::read_to_string(&temp_file).unwrap();
                let parsed = json::parse(&raw).unwrap();
                let obj = parsed.as_object().unwrap();
                assert_eq!(obj.len(), 1, "temp settings must contain ONLY statusLine");
                assert_eq!(obj[0].0, "statusLine");
                let sl = parsed.get("statusLine").expect("statusLine key");
                assert_eq!(sl.get_str("type"), Some("command"));
                let cmd = sl.get_str("command").unwrap();
                assert!(cmd.starts_with('"'), "spaced helper path must be quoted: {cmd}");
                assert!(cmd.contains("Program Files/Miny App/miny-status.exe\" --session s1"));
            }
            other => panic!("expected Applied, got {other:?}"),
        }

        // 3. Existing `--settings <user_file>` -> NEVER reads or copies user file; preserves user args!
        let user_settings = dir.join("user-custom-secret.json");
        let user_secret = r#"{"apiKeyHelper":"CANARY_USER_SETTING_DO_NOT_COPY","model":"synth"}"#;
        fs::write(&user_settings, user_secret).unwrap();
        let before_files: Vec<_> = fs::read_dir(&user_space_tmp)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name())
            .collect();

        let conflict_space = prepare_claude_launch_settings(
            "s2",
            Some(&fake_helper),
            &user_space_tmp,
            &[
                "--continue".into(),
                "--settings".into(),
                user_settings.to_string_lossy().into_owned(),
            ],
        );
        match conflict_space {
            ClaudeLaunchSettings::UserSettingsPreserved { args, .. } => {
                assert_eq!(args.len(), 3);
                assert_eq!(args[0], "--continue");
                assert_eq!(args[1], "--settings");
                assert_eq!(PathBuf::from(&args[2]), user_settings);
            }
            other => panic!("expected UserSettingsPreserved, got {other:?}"),
        }
        // Also test `--settings=<val>` equals syntax.
        let conflict_eq = prepare_claude_launch_settings(
            "s3",
            Some(&fake_helper),
            &user_space_tmp,
            &[format!("--settings={}", user_settings.display())],
        );
        assert!(matches!(
            conflict_eq,
            ClaudeLaunchSettings::UserSettingsPreserved { ref args, .. }
                if args.len() == 1 && args[0].starts_with("--settings=")
        ));

        // Verify NO new temp file was created and NO temp file contains user's secret!
        let after_files: Vec<_> = fs::read_dir(&user_space_tmp)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name())
            .collect();
        assert_eq!(before_files, after_files, "conflict must not create temp copy");
        for entry in fs::read_dir(&user_space_tmp).unwrap().flatten() {
            let content = fs::read_to_string(entry.path()).unwrap();
            assert!(!content.contains("CANARY_USER_SETTING_DO_NOT_COPY"));
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stale_temp_settings_left_after_crash_are_cleaned_up_on_next_startup() {
        let dir = temp_fixture_dir("crash-sweep");
        let dead_new = dir.join("claude-settings-s1-pid99999991-0.json");
        let dead_legacy = dir.join("claude-settings-s2-99999992.json");
        let live_mine = dir.join(format!(
            "claude-settings-s3-pid{}-0.json",
            std::process::id()
        ));
        let live_other = dir.join("claude-settings-s4-pid424242-0.json");
        let unrelated = dir.join("unrelated.json");

        for p in [&dead_new, &dead_legacy, &live_mine, &live_other, &unrelated] {
            fs::write(p, b"{}").unwrap();
        }

        let removed = cleanup_stale_temp_settings_with(&dir, |pid| pid == 424_242);
        assert_eq!(removed, 2, "must sweep both crashed-process temp files");
        assert!(!dead_new.exists());
        assert!(!dead_legacy.exists());
        assert!(live_mine.exists(), "current process file must remain");
        assert!(live_other.exists(), "other live process file must remain");
        assert!(unrelated.exists(), "unrelated files must never be deleted");

        // Also verify real OS liveness check removes a dead PID leftover file.
        let dead_real = dir.join("claude-settings-s9-pid99999999-0.json");
        fs::write(&dead_real, b"{}").unwrap();
        let removed_real = cleanup_stale_temp_settings(&dir);
        assert!(removed_real >= 1);
        assert!(!dead_real.exists());
        assert!(live_mine.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_argument_quoting_handles_spaces_embedded_quotes_and_trailing_backslashes() {
        assert_eq!(quote_windows_arg("--settings"), "--settings");
        assert_eq!(
            quote_windows_arg(r"C:\Program Files\Miny\claude.exe"),
            r#""C:\Program Files\Miny\claude.exe""#
        );
        assert_eq!(
            quote_windows_arg(r"C:\Users\Ad Soyad\AppData\Local\Miny\tmp\claude-settings-s1.json"),
            r#""C:\Users\Ad Soyad\AppData\Local\Miny\tmp\claude-settings-s1.json""#
        );
        assert_eq!(
            quote_windows_arg(r"C:\Users\Ad Soyad\"),
            r#""C:\Users\Ad Soyad\\""#
        );
    }

    // -------------------------------------------------------------------------
    // Codex rollout reverse-tail fixture tests
    // -------------------------------------------------------------------------

    #[test]
    fn codex_home_priority_order_is_miny_then_codex_then_user_home() {
        assert_eq!(
            codex::resolve_codex_home_from(
                Some("C:\\Users\\test\\miny-codex".into()),
                Some("C:\\Users\\test\\codex-env".into()),
                Some("C:\\Users\\test".into()),
            ),
            Some(PathBuf::from("C:\\Users\\test\\miny-codex"))
        );
        assert_eq!(
            codex::resolve_codex_home_from(
                None,
                Some("C:\\Users\\test\\codex-env".into()),
                Some("C:\\Users\\test".into()),
            ),
            Some(PathBuf::from("C:\\Users\\test\\codex-env"))
        );
        assert_eq!(
            codex::resolve_codex_home_from(None, None, Some("C:\\Users\\test".into())),
            Some(PathBuf::from("C:\\Users\\test").join(".codex"))
        );
    }

    #[test]
    fn codex_orca_discovery_selects_newest_rollout_without_exposing_account_path() {
        let root = temp_fixture_dir("codex-orca");
        let accounts = root.join("accounts");
        let older = accounts.join("synthetic-a").join("home").join("sessions");
        let newer = accounts.join("synthetic-b").join("home").join("sessions");
        fs::create_dir_all(&older).unwrap();
        fs::create_dir_all(&newer).unwrap();
        fs::write(older.join("rollout-old.jsonl"), "{}").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(newer.join("rollout-new.jsonl"), "{}").unwrap();

        let selected = discover_latest_orca_codex_home(&accounts).unwrap();
        assert_eq!(selected, accounts.join("synthetic-b").join("home"));
        let diagnostic = format!("files={} found={}", count_fixture_rollouts(&accounts), selected.is_dir());
        assert!(!diagnostic.contains("synthetic-a"));
        assert!(!diagnostic.contains("synthetic-b"));
    }

    fn count_fixture_rollouts(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().flatten().map(|entry| {
            if entry.path().is_dir() { count_fixture_rollouts(&entry.path()) }
            else { usize::from(entry.file_name().to_string_lossy().starts_with("rollout-")) }
        }).sum()
    }

    #[test]
    fn codex_rollout_tail_reads_latest_token_count_and_survives_truncated_last_line() {
        let dir = temp_fixture_dir("codex-tail");
        let rollout = dir.join("rollout-2026-12-19-synth.jsonl");
        let mut lines = String::new();
        // Old event
        lines.push_str(r#"{"timestamp":"2026-12-18T10:00:00Z","type":"event_msg","payload":{"type":"token_count","info":{"model_context_window":200000,"last_token_usage":{"input_tokens":100000,"cached_input_tokens":50000}},"rate_limits":{"primary":{"used_percent":10,"resets_at":1800000000,"window_minutes":43200},"secondary":null}}}"#);
        lines.push('\n');
        // Chat filler lines (must be skipped without parsing)
        for i in 0..50 {
            lines.push_str(&format!(
                r#"{{"timestamp":"2026-12-18T11:00:00Z","type":"response_item","payload":{{"type":"message","content":"SYNTHETIC_CHAT_SECRET_{i}"}}}}"#
            ));
            lines.push('\n');
        }
        // Latest complete token_count event: 50k input out of 200k => 75% remaining (cached NOT added!)
        lines.push_str(r#"{"timestamp":"2026-12-18T12:50:00Z","type":"event_msg","payload":{"type":"token_count","info":{"model_context_window":200000,"last_token_usage":{"input_tokens":50000,"cached_input_tokens":40000},"total_token_usage":{"input_tokens":999999}},"rate_limits":{"primary":{"used_percent":38,"resets_at":1801500000,"window_minutes":43200},"secondary":null}}}"#);
        lines.push('\n');
        // Truncated live-write last line (missing closing braces)
        lines.push_str(r#"{"timestamp":"2026-12-18T12:55:00Z","type":"event_msg","payload":{"type":"token_count","info":{"model_context_wind"#);

        fs::write(&rollout, lines).unwrap();

        let snap = read_rollout_tail(&rollout, DEFAULT_TAIL_MAX_BYTES)
            .expect("read tail")
            .expect("snapshot found");
        assert_eq!(snap.context_remaining_pct, Some(75));
        assert_eq!(snap.context_window_size, Some(200_000));
        assert_eq!(snap.last_input_tokens, Some(50_000));
        let primary = snap.primary_quota.as_ref().expect("primary quota");
        assert_eq!(primary.remaining_pct, Some(62));
        assert_eq!(primary.window_minutes, Some(43_200));
        assert_eq!(primary.resets_at_epoch, Some(1_801_500_000));
        assert_eq!(snap.secondary_quota, None);
        assert_eq!(
            snap.event_timestamp_epoch,
            parse_iso8601_epoch("2026-12-18T12:50:00Z")
        );
        assert_eq!(snap.parse_errors, 1, "truncated trailing line must be counted");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn codex_rollout_without_token_count_or_beyond_tail_cap_returns_none() {
        let dir = temp_fixture_dir("codex-none");

        // 1. No token_count events at all
        let empty_events = dir.join("rollout-no-tc.jsonl");
        fs::write(
            &empty_events,
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}\n{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\"}}\n",
        )
        .unwrap();
        assert_eq!(
            read_rollout_tail(&empty_events, DEFAULT_TAIL_MAX_BYTES).unwrap(),
            None
        );

        // 2. Bounded tail cap: token_count sits before a huge padding tail exceeding max_bytes
        let bounded = dir.join("rollout-bounded.jsonl");
        let mut content = String::from(
            r#"{"timestamp":"2026-12-18T10:00:00Z","type":"event_msg","payload":{"type":"token_count","info":{"model_context_window":100000,"last_token_usage":{"input_tokens":20000}},"rate_limits":{"primary":{"used_percent":25,"resets_at":1800000000,"window_minutes":43200}}}}"#,
        );
        content.push('\n');
        let pad_line = format!("{{\"type\":\"response_item\",\"pad\":\"{}\"}}\n", "a".repeat(200));
        for _ in 0..30 {
            content.push_str(&pad_line);
        }
        fs::write(&bounded, &content).unwrap();
        // Cap at 1024 bytes -> token_count at byte 0 is outside the tail cap!
        assert_eq!(read_rollout_tail(&bounded, 1024).unwrap(), None);
        // Cap large enough -> finds it.
        let found = read_rollout_tail(&bounded, 16 * 1024).unwrap().unwrap();
        assert_eq!(found.context_remaining_pct, Some(80));
        assert_eq!(found.primary_quota.unwrap().remaining_pct, Some(75));

        // 3. Zero window size and overflowing input tokens handled safely without division by zero.
        let zero_win = dir.join("rollout-zero-win.jsonl");
        fs::write(
            &zero_win,
            "{\"timestamp\":\"2026-12-18T10:00:00Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"model_context_window\":0,\"last_token_usage\":{\"input_tokens\":500}},\"rate_limits\":{\"primary\":{\"used_percent\":12,\"resets_at\":1800000000,\"window_minutes\":43200}}}}\n",
        )
        .unwrap();
        let zw = read_rollout_tail(&zero_win, DEFAULT_TAIL_MAX_BYTES)
            .unwrap()
            .unwrap();
        assert_eq!(zw.context_remaining_pct, None);
        assert_eq!(zw.primary_quota.unwrap().remaining_pct, Some(88));

        let overflow = dir.join("rollout-overflow.jsonl");
        fs::write(
            &overflow,
            "{\"timestamp\":\"2026-12-18T10:00:00Z\",\"type\":\"event_msg\",\"payload\":{\"type\":\"token_count\",\"info\":{\"model_context_window\":100000,\"last_token_usage\":{\"input_tokens\":140000}}}}\n",
        )
        .unwrap();
        let ov = read_rollout_tail(&overflow, DEFAULT_TAIL_MAX_BYTES)
            .unwrap()
            .unwrap();
        assert_eq!(ov.context_remaining_pct, Some(0));

        let _ = fs::remove_dir_all(&dir);
    }

    // -------------------------------------------------------------------------
    // agy usage JSON fixture & timeout tests
    // -------------------------------------------------------------------------

    #[test]
    fn agy_json_parses_pro_free_workspace_and_rejects_conversation_fallback() {
        // 1. Pro/Ultra with two groups (5h + weekly)
        let pro_json = r#"{
            "conversation_id": "",
            "status": "SUCCESS",
            "num_turns": 0,
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {"id": "g-w", "window": "weekly", "remaining_fraction": 0.72, "reset_time": "2026-12-22T20:20:07Z"},
                                {"id": "g-5h", "window": "5h", "remaining_fraction": 0.85, "reset_time": "2026-12-19T22:00:00Z"}
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {"id": "3p-w", "window": "weekly", "remaining_fraction": 0.40, "reset_time": "2026-12-22T20:05:06Z"},
                                {"id": "3p-5h", "window": "5h", "remaining_fraction": 1.0}
                            ]
                        }
                    ]
                }
            }
        }"#;
        let pro = parse_agy_usage_json(pro_json, Some(1_800_000_000)).expect("parse Pro");
        assert_eq!(pro.plan, AgyPlanKind::ProOrUltra);
        assert_eq!(pro.groups.len(), 2);
        assert_eq!(pro.groups[0].kind, AgyGroupKind::Gemini);
        assert_eq!(pro.groups[0].five_hour.as_ref().unwrap().remaining_pct, Some(85));
        assert_eq!(pro.groups[0].weekly.as_ref().unwrap().remaining_pct, Some(72));
        assert_eq!(pro.groups[1].kind, AgyGroupKind::ClaudeAndGpt);
        assert_eq!(pro.groups[1].five_hour.as_ref().unwrap().remaining_pct, Some(100));
        assert_eq!(pro.groups[1].weekly.as_ref().unwrap().remaining_pct, Some(40));
        assert_eq!(pro.context_remaining_pct, None);
        assert!(!pro.session_status_known);

        // 2. Free/Plus (weekly only)
        let free_json = r#"{
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {"window": "weekly", "remaining_fraction": 0.65, "reset_time": "2026-12-25T00:00:00Z"}
                            ]
                        }
                    ]
                }
            }
        }"#;
        let free = parse_agy_usage_json(free_json, Some(1_800_000_000)).expect("parse Free");
        assert_eq!(free.plan, AgyPlanKind::FreeOrPlus);
        assert_eq!(free.groups[0].five_hour, None);
        assert_eq!(free.groups[0].weekly.as_ref().unwrap().remaining_pct, Some(65));

        // 3. Workspace / Teams (no numeric buckets, info text)
        let ws_json = r#"{
            "status": "SUCCESS",
            "response": "Gemini Teams Quota - shared team allocation",
            "command": {
                "name": "usage",
                "data": {
                    "description": "Shared Google Workspace Teams quota.",
                    "groups": []
                }
            }
        }"#;
        let ws = parse_agy_usage_json(ws_json, Some(1_800_000_000)).expect("parse Workspace");
        assert!(matches!(
            ws.plan,
            AgyPlanKind::WorkspaceOrPayg { ref info_text } if info_text.contains("Teams")
        ));
        assert!(ws.groups.is_empty());

        // 4. Safety guard: rejects response that looks like a chat turn
        let bad_turn = r#"{"conversation_id":"00000000-0000-0000-0000-000000000003","num_turns":1,"status":"SUCCESS","command":{"name":"usage","data":{"groups":[]}}}"#;
        assert_eq!(
            parse_agy_usage_json(bad_turn, None),
            Err(AgyFetchError::UnexpectedConversation)
        );
    }

    #[test]
    fn agy_fetch_failures_have_distinct_static_turkish_hints() {
        assert!(AgyFetchError::BinaryNotFound.user_hint_tr().contains("agy bulunamadı"));
        assert!(AgyFetchError::Timeout.user_hint_tr().contains("zaman aşımı"));
        assert!(AgyFetchError::Unauthorized.user_hint_tr().contains("oturumu açılmamış"));
        assert!(AgyFetchError::NoData.user_hint_tr().contains("verisi yok"));
        assert_ne!(
            AgyFetchError::Unauthorized.user_hint_tr(),
            AgyFetchError::NoData.user_hint_tr()
        );
    }

    #[test]
    fn agy_subprocess_enforces_timeout_and_parses_fake_command_output() {
        let dir = temp_fixture_dir("agy-subproc");

        #[cfg(windows)]
        {
            let script = dir.join("fake_agy_ok.cmd");
            fs::write(
                &script,
                "@echo off\r\nif not \"%AGY_CLI_DISABLE_AUTO_UPDATE%\"==\"true\" exit /b 9\r\necho {\"status\":\"SUCCESS\",\"command\":{\"name\":\"usage\",\"data\":{\"groups\":[{\"name\":\"Gemini Models\",\"buckets\":[{\"window\":\"weekly\",\"remaining_fraction\":0.75}]}]}}}\r\n",
            )
            .unwrap();
            let script_str = script.to_string_lossy().into_owned();
            let snap = fetch_agy_usage_with_command(
                Path::new("cmd.exe"),
                &["/C", &script_str],
                Duration::from_secs(5),
                Some(1_800_000_000),
            )
            .expect("fake agy ok");
            assert_eq!(snap.plan, AgyPlanKind::FreeOrPlus);
            assert_eq!(snap.groups[0].weekly.as_ref().unwrap().remaining_pct, Some(75));

            let started = std::time::Instant::now();
            let slow_err = fetch_agy_usage_with_command(
                Path::new("cmd.exe"),
                &["/C", "ping -n 10 127.0.0.1 >NUL"],
                Duration::from_millis(200),
                Some(1_800_000_000),
            );
            assert_eq!(slow_err, Err(AgyFetchError::Timeout));
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "timeout should kill child tree promptly, took {:?}",
                started.elapsed()
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    // -------------------------------------------------------------------------
    // Staleness, formatting, tracker, and CANARY field-selective privacy tests
    // -------------------------------------------------------------------------

    #[test]
    fn staleness_and_turkish_time_formatting_work_deterministically() {
        let now = 1_800_010_000;
        assert!(!is_timestamp_stale(Some(now - 600), now, CLAUDE_STALE_SECS));
        assert!(is_timestamp_stale(Some(now - 900), now, CLAUDE_STALE_SECS));
        assert!(!is_timestamp_stale(Some(now - 1700), now, CODEX_STALE_SECS));
        assert!(is_timestamp_stale(Some(now - 1800), now, CODEX_STALE_SECS));
        assert!(!is_timestamp_stale(None, now, CODEX_STALE_SECS));

        assert_eq!(
            format_reset_countdown_tr(now + 2 * 3600 + 10 * 60, now),
            "2 sa 10 dk sonra"
        );
        assert_eq!(format_reset_countdown_tr(now + 3 * 3600, now), "3 sa sonra");
        assert_eq!(
            format_reset_countdown_tr(now + 3 * 86_400, now),
            "3 gün sonra"
        );
        assert_eq!(format_reset_countdown_tr(now - 5, now), "");

        let ts = parse_iso8601_epoch("2026-12-19T12:50:00Z").unwrap();
        let same_day = parse_iso8601_epoch("2026-12-19T13:10:00Z").unwrap();
        let next_day = parse_iso8601_epoch("2026-12-20T09:00:00Z").unwrap();
        assert_eq!(
            format_updated_note_tr(ts, same_day, 0, false),
            "son güncelleme 12:50"
        );
        assert_eq!(
            format_updated_note_tr(ts, next_day, 0, true),
            "eski · son güncelleme dün 12:50"
        );
    }

    #[test]
    fn privacy_canary_strings_are_skipped_without_allocation_and_never_leak_to_types_or_errors() {
        let canary_chat = "CANARY_PROMPT_9981_NO_LEAK";
        let canary_token = "CANARY_OAUTH_7742_NO_LEAK";
        let canary_sid = "00000000-0000-0000-0000-000000000777";

        // 1. Claude statusLine streaming scanner skips disallowed strings/containers without allocating.
        let claude_fixture = format!(
            r#"{{
                "session_id": "{canary_sid}",
                "session_name": "{canary_chat}",
                "transcript_path": "C:\\Users\\test\\proj\\{canary_chat}.jsonl",
                "cwd": "C:\\Users\\test\\proj\\{canary_chat}",
                "workspace": {{"current_dir": "C:\\Users\\test\\proj\\{canary_chat}"}},
                "cost": {{"total_cost_usd": 1.5, "note": "{canary_token}"}},
                "oauth_token": "{canary_token}",
                "messages": [{{"role":"user","content":"{canary_chat}"}}],
                "model": {{"id":"CANARY_MODEL_ID","display_name":"Synth"}},
                "context_window": {{"remaining_percentage": 82}},
                "rate_limits": {{"five_hour": {{"used_percentage": 15, "resets_at": 1800001000}}}}
            }}"#
        );
        let (claude_snap, claude_stats) =
            claude::parse_statusline_json_with_stats(&claude_fixture, Some(1_800_000_000))
                .expect("scan claude statusline");
        assert_eq!(
            claude_stats.allocated_strings, 1,
            "only allowlisted model.display_name may allocate a String"
        );
        assert!(claude_stats.skipped_strings >= 7);
        assert!(claude_stats.skipped_containers >= 3);
        let claude_dbg = format!("{claude_snap:?}");
        for forbidden in [canary_chat, canary_token, canary_sid, "CANARY"] {
            assert!(!claude_dbg.contains(forbidden));
        }

        // 2. Claude session file scanner: ZERO heap String allocations!
        let session_fixture = format!(
            r#"{{"pid":4242,"status":"waiting","sessionId":"{canary_sid}","cwd":"C:\\Users\\test\\proj\\{canary_chat}","name":"{canary_chat}","waitingFor":"{canary_chat}","token":"{canary_token}","extra":{{"nested":"{canary_chat}"}}}}"#
        );
        let (session_snap, session_stats) =
            claude::parse_claude_session_file_with_stats(&session_fixture)
                .expect("scan claude session");
        assert_eq!(
            session_stats.allocated_strings, 0,
            "Claude session scanner must allocate ZERO heap Strings"
        );
        assert!(session_stats.skipped_strings >= 5);
        assert!(session_stats.skipped_containers >= 1);
        let session_dbg = format!("{session_snap:?}");
        for forbidden in [canary_chat, canary_token, canary_sid, "CANARY"] {
            assert!(!session_dbg.contains(forbidden));
        }

        // 3. Codex rollout JSONL scanner: ZERO heap String allocations!
        let codex_line = format!(
            "{{\"timestamp\":\"2026-12-19T10:01:00Z\",\"type\":\"event_msg\",\"payload\":{{\"type\":\"token_count\",\"prompt\":\"{canary_chat}\",\"auth\":\"{canary_token}\",\"messages\":[{{\"text\":\"{canary_chat}\"}}],\"info\":{{\"model_context_window\":100000,\"last_token_usage\":{{\"input_tokens\":30000}}}},\"rate_limits\":{{\"primary\":{{\"used_percent\":40,\"resets_at\":1800050000,\"window_minutes\":43200}}}}}}}}"
        );
        let (matched, codex_stats) =
            codex::scan_rollout_line_for_test(&codex_line).expect("scan codex line");
        assert!(matched);
        assert_eq!(
            codex_stats.allocated_strings, 0,
            "Codex rollout scanner must allocate ZERO heap Strings"
        );
        assert!(codex_stats.skipped_strings >= 3);
        assert!(codex_stats.skipped_containers >= 1);

        let dir = temp_fixture_dir("privacy-codex");
        let rollout = dir.join("rollout-privacy.jsonl");
        let rollout_text = format!(
            "{{\"timestamp\":\"2026-12-19T10:00:00Z\",\"type\":\"response_item\",\"payload\":{{\"type\":\"message\",\"text\":\"{canary_chat}\"}}}}\n{codex_line}\n"
        );
        fs::write(&rollout, rollout_text).unwrap();
        let codex_snap = read_rollout_tail(&rollout, DEFAULT_TAIL_MAX_BYTES)
            .unwrap()
            .unwrap();
        let codex_dbg = format!("{codex_snap:?}");
        for forbidden in [canary_chat, canary_token, "CANARY"] {
            assert!(!codex_dbg.contains(forbidden));
        }

        // 4. Error messages on broken JSON carrying CANARY must NEVER echo CANARY.
        let broken_claude = format!(r#"{{"pid":1,"waitingFor":"{canary_chat}"#);
        let err1 = parse_claude_session_file(&broken_claude).unwrap_err();
        assert!(!err1.to_string().contains("CANARY"));
        assert!(!format!("{err1:?}").contains("CANARY"));

        let broken_sl = format!(r#"{{"transcript_path":"{canary_chat}"#);
        let err2 = parse_statusline_json(&broken_sl, None).unwrap_err();
        assert!(!err2.to_string().contains("CANARY"));
        assert!(!format!("{err2:?}").contains("CANARY"));

        let bad_agy = format!(r#"{{"status":"{canary_chat}","command":{{"name":"{canary_token}","data":{{}}}}}}"#);
        let err3 = parse_agy_usage_json(&bad_agy, None).unwrap_err();
        assert!(!err3.to_string().contains("CANARY"));
        assert!(!format!("{err3:?}").contains("CANARY"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn agy_canary_fields_are_skipped_without_allocation_in_single_json_ndjson_and_errors() {
        let c_conv = "CANARY_AGY_CONV_ID_9011";
        let c_resp = "CANARY_AGY_RESPONSE_9022";
        let c_email = "canary-user-9033@example.invalid";
        let c_acct = "CANARY_ACCOUNT_ID_9044";
        let c_org = "CANARY_ORG_NAME_9055";
        let c_tok = "CANARY_OAUTH_TOKEN_9066";
        let c_cmd = "CANARY_CMD_RAW_9077";
        let c_data_email = "canary-data-9088@example.invalid";
        let c_nested = "CANARY_NESTED_SECRET_9099";
        let c_arr = "CANARY_ARRAY_ITEM_9100";
        let c_grp = "CANARY_GROUP_NOTE_9111";
        let c_bkt = "CANARY_BUCKET_ID_9122";
        let c_trace = "CANARY_BUCKET_TRACE_9133";

        // 1. Minimal allowlist-only Pro/Ultra fixture establishes exact zero-skip baseline.
        let minimal_fixture = r#"{
            "status": "SUCCESS",
            "num_turns": 0,
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                {"window": "weekly", "remaining_fraction": 0.72, "reset_time": "2026-12-22T20:20:07Z"},
                                {"window": "5h", "remaining_fraction": 0.85, "reset_time": "2026-12-19T22:00:00Z"}
                            ]
                        },
                        {
                            "name": "Claude and GPT models",
                            "buckets": [
                                {"window": "weekly", "remaining_fraction": 0.40, "reset_time": "2026-12-22T20:05:06Z"},
                                {"window": "5h", "remaining_fraction": 1.0}
                            ]
                        }
                    ]
                }
            }
        }"#;
        let (min_snap, min_stats) =
            agy::parse_agy_usage_json_with_stats(minimal_fixture, Some(1_800_000_000))
                .expect("scan minimal agy fixture");
        assert_eq!(min_stats.allocated_strings, 0);
        assert_eq!(min_stats.skipped_strings, 0);
        assert_eq!(min_stats.skipped_containers, 0);

        // 2. Schema-valid agy fixture enriched with unique CANARY strings across disallowed fields.
        let canary_fixture = format!(
            r#"{{
                "conversation_id": "{c_conv}",
                "response": "{c_resp}",
                "email": "{c_email}",
                "account": {{"id": "{c_acct}", "org": "{c_org}", "tokens": ["{c_tok}"]}},
                "status": "SUCCESS",
                "num_turns": 0,
                "command": {{
                    "name": "usage",
                    "raw_prompt": "{c_cmd}",
                    "data": {{
                        "user_email": "{c_data_email}",
                        "metadata": {{"nested_secret": "{c_nested}", "items": ["{c_arr}"]}},
                        "groups": [
                            {{
                                "name": "Gemini Models",
                                "secret_note": "{c_grp}",
                                "buckets": [
                                    {{"id": "{c_bkt}", "extra": {{"trace": "{c_trace}"}}, "window": "weekly", "remaining_fraction": 0.72, "reset_time": "2026-12-22T20:20:07Z"}},
                                    {{"window": "5h", "remaining_fraction": 0.85, "reset_time": "2026-12-19T22:00:00Z"}}
                                ]
                            }},
                            {{
                                "name": "Claude and GPT models",
                                "buckets": [
                                    {{"window": "weekly", "remaining_fraction": 0.40, "reset_time": "2026-12-22T20:05:06Z"}},
                                    {{"window": "5h", "remaining_fraction": 1.0}}
                                ]
                            }}
                        ]
                    }}
                }}
            }}"#
        );
        let (canary_snap, canary_stats) =
            agy::parse_agy_usage_json_with_stats(&canary_fixture, Some(1_800_000_000))
                .expect("scan valid agy CANARY fixture");
        assert_eq!(canary_snap, min_snap, "CANARY fields must not alter quota snapshot");
        assert_eq!(
            canary_stats.allocated_strings, 0,
            "standard agy fixture must allocate ZERO heap Strings from JSON"
        );
        assert!(
            canary_stats.skipped_strings >= min_stats.skipped_strings + 15,
            "expected disallowed CANARY strings to be skipped in-place, got {canary_stats:?}"
        );
        assert!(
            canary_stats.skipped_containers >= min_stats.skipped_containers + 5,
            "expected disallowed nested objects/arrays to be skipped in-place, got {canary_stats:?}"
        );
        let canary_dbg = format!("{canary_snap:?}");
        for forbidden in [
            "CANARY",
            "example.invalid",
            c_conv,
            c_resp,
            c_email,
            c_acct,
            c_org,
            c_tok,
            c_cmd,
            c_data_email,
            c_nested,
            c_arr,
            c_grp,
            c_bkt,
            c_trace,
        ] {
            assert!(
                !canary_dbg.contains(forbidden),
                "CANARY leaked into AgyQuotaSnapshot Debug: {forbidden}"
            );
        }

        // 3. Mutation guard: `response` must NEVER be inspected, even when `groups` is empty.
        let resp_only_fixture = r#"{
            "status": "SUCCESS",
            "response": "CANARY_PAYG_WORKSPACE_TEAM_AI_CREDITS",
            "command": {"name": "usage", "data": {"groups": []}}
        }"#;
        let (resp_snap, resp_stats) =
            agy::parse_agy_usage_json_with_stats(resp_only_fixture, Some(1_800_000_000))
                .expect("scan response-only fixture");
        assert_eq!(
            resp_snap.plan,
            AgyPlanKind::Unknown,
            "top-level response must be skipped and never classify plan"
        );
        assert_eq!(resp_stats.allocated_strings, 0);
        assert!(resp_stats.skipped_strings >= 1);
        assert!(!format!("{resp_snap:?}").contains("CANARY"));

        // 4. PAYG classification via `command.data.description` uses static UI text (zero alloc, no echo).
        let payg_fixture = r#"{
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "description": "Pay-as-you-go AI credits for CANARY_DESC_SECRET_9144",
                    "groups": []
                }
            }
        }"#;
        let (payg_snap, payg_stats) =
            agy::parse_agy_usage_json_with_stats(payg_fixture, Some(1_800_000_000))
                .expect("scan PAYG fixture");
        assert!(matches!(
            payg_snap.plan,
            AgyPlanKind::WorkspaceOrPayg { ref info_text } if info_text.contains("PAYG")
        ));
        assert_eq!(payg_stats.allocated_strings, 0);
        assert!(!format!("{payg_snap:?}").contains("CANARY"));

        // 5. Streaming NDJSON fallback skips disallowed fields across lines without allocating.
        let ndjson_fixture = format!(
            "{{\"event\":\"debug\",\"email\":\"{c_email}\",\"blob\":{{\"secret\":\"{c_nested}\"}}}}\n\
             {{\"conversation_id\":\"{c_conv}\",\"response\":\"{c_resp}\",\"account\":{{\"id\":\"{c_acct}\"}},\"status\":\"SUCCESS\",\"num_turns\":0,\"command\":{{\"name\":\"usage\",\"data\":{{\"groups\":[{{\"name\":\"Gemini Models\",\"buckets\":[{{\"id\":\"{c_bkt}\",\"window\":\"weekly\",\"remaining_fraction\":0.55}}]}}]}}}}}}\n\
             non-json trailing line {c_tok}\n"
        );
        let (ndjson_snap, ndjson_stats) =
            agy::parse_agy_usage_json_with_stats(&ndjson_fixture, Some(1_800_000_000))
                .expect("scan NDJSON agy fixture");
        assert_eq!(ndjson_snap.plan, AgyPlanKind::FreeOrPlus);
        assert_eq!(
            ndjson_snap.groups[0].weekly.as_ref().unwrap().remaining_pct,
            Some(55)
        );
        assert_eq!(ndjson_stats.allocated_strings, 0);
        assert!(ndjson_stats.skipped_strings >= 4);
        assert!(ndjson_stats.skipped_containers >= 1);
        assert!(!format!("{ndjson_snap:?}").contains("CANARY"));

        // 6. Unknown custom group name is strictly bounded and drops overflow CANARY suffix.
        let long_group_fixture = r#"{
            "status": "SUCCESS",
            "command": {
                "name": "usage",
                "data": {
                    "groups": [
                        {
                            "name": "Custom Alpha Model Group 012345678901234567890123456789 CANARY_OVERFLOW_SUFFIX_9155",
                            "buckets": [{"window": "5h", "remaining_fraction": 0.9}]
                        }
                    ]
                }
            }
        }"#;
        let (long_snap, long_stats) =
            agy::parse_agy_usage_json_with_stats(long_group_fixture, Some(1_800_000_000))
                .expect("scan bounded custom group");
        assert_eq!(long_stats.allocated_strings, 1);
        assert!(long_snap.groups[0].display_name.chars().count() <= 48);
        assert!(!format!("{long_snap:?}").contains("CANARY_OVERFLOW_SUFFIX_9155"));

        // 7. Error paths (UnexpectedConversation, oversized status/name, malformed JSON) never echo CANARY.
        let conv_err_fixture = format!(
            r#"{{"num_turns":1,"conversation_id":"{c_conv}","response":"{c_resp}","status":"SUCCESS","command":{{"name":"usage","data":{{"groups":[]}}}}}}"#
        );
        let conv_err = parse_agy_usage_json(&conv_err_fixture, None).unwrap_err();
        assert_eq!(conv_err, AgyFetchError::UnexpectedConversation);
        assert!(!conv_err.to_string().contains("CANARY"));
        assert!(!format!("{conv_err:?}").contains("CANARY"));

        let oversized_status = format!(
            r#"{{"status":"CANARY_VERY_LONG_INVALID_STATUS_VALUE_EXCEEDING_32_BYTES_{c_tok}","command":{{"name":"usage","data":{{"groups":[]}}}}}}"#
        );
        let status_err = parse_agy_usage_json(&oversized_status, None).unwrap_err();
        assert!(matches!(status_err, AgyFetchError::InvalidOutput(_)));
        assert!(!status_err.to_string().contains("CANARY"));
        assert!(!format!("{status_err:?}").contains("CANARY"));

        let broken_agy = format!(r#"{{"conversation_id":"{c_conv}","response":"{c_resp}"#);
        let broken_err = parse_agy_usage_json(&broken_agy, None).unwrap_err();
        assert!(matches!(broken_err, AgyFetchError::InvalidOutput(_)));
        assert!(!broken_err.to_string().contains("CANARY"));
        assert!(!format!("{broken_err:?}").contains("CANARY"));
    }

    #[test]
    fn local_tracker_returns_none_when_disk_is_unchanged() {
        let dir = temp_fixture_dir("tracker");
        let status_dir = dir.join("status");
        let claude_sess_dir = dir.join("claude_sessions");
        let codex_home = dir.join("codex");
        let codex_day = codex_home
            .join("sessions")
            .join("2026")
            .join("12")
            .join("19");
        fs::create_dir_all(&status_dir).unwrap();
        fs::create_dir_all(&claude_sess_dir).unwrap();
        fs::create_dir_all(&codex_day).unwrap();

        fs::write(
            status_dir.join("s1.json"),
            r#"{"updated_at":1800000100,"context_window":{"remaining_percentage":90},"rate_limits":{"five_hour":{"used_percentage":10,"resets_at":1800005000}}}"#,
        )
        .unwrap();
        fs::write(
            claude_sess_dir.join("5555.json"),
            r#"{"pid":5555,"status":"waiting"}"#,
        )
        .unwrap();
        fs::write(
            codex_day.join("rollout-2026-12-19.jsonl"),
            r#"{"timestamp":"2026-12-19T12:00:00Z","type":"event_msg","payload":{"type":"token_count","info":{"model_context_window":100000,"last_token_usage":{"input_tokens":25000}},"rate_limits":{"primary":{"used_percent":20,"resets_at":1801000000,"window_minutes":43200}}}}"#,
        )
        .unwrap();

        let mut tracker = LocalUsageTracker::new(
            status_dir.clone(),
            Some(claude_sess_dir),
            Some(codex_home),
        );
        let first = tracker.poll_local().expect("initial poll produces snapshot");
        assert_eq!(first.claude_sessions["s1"].context_remaining_pct, Some(90));
        assert_eq!(
            first.claude_pid_status[&5555].status,
            ClaudeRuntimeStatus::Waiting
        );
        assert_eq!(first.codex.as_ref().unwrap().context_remaining_pct, Some(75));

        // Second poll with no file changes MUST return None (zero unnecessary redraws).
        assert_eq!(tracker.poll_local(), None);

        // Mutate s1.json -> next poll detects change and returns updated snapshot.
        fs::write(
            status_dir.join("s1.json"),
            r#"{"updated_at":1800000200,"context_window":{"remaining_percentage":64},"rate_limits":{"five_hour":{"used_percentage":25,"resets_at":1800005000}}}"#,
        )
        .unwrap();
        // Same length as before, so only the time tells them apart; a coarse clock can give both
        // writes the same one.
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(2);
        fs::File::options().write(true).open(status_dir.join("s1.json")).unwrap().set_modified(later).unwrap();
        let second = tracker
            .poll_local()
            .expect("updated file triggers snapshot");
        assert_eq!(second.claude_sessions["s1"].context_remaining_pct, Some(64));

        // Disabling Claude reading clears Claude quota/context/status while preserving Codex.
        let disabled = tracker
            .set_claude_enabled(false)
            .expect("disabling claude produces cleared snapshot");
        assert!(disabled.claude_quota.is_none());
        assert!(disabled.claude_sessions.is_empty());
        assert!(disabled.claude_pid_status.is_empty());
        assert_eq!(
            disabled.codex.as_ref().unwrap().context_remaining_pct,
            Some(75)
        );
        assert_eq!(tracker.poll_local(), None);

        // Re-enabling Claude reading restores data on demand.
        let reenabled = tracker
            .set_claude_enabled(true)
            .expect("re-enabling claude reloads snapshot");
        assert_eq!(reenabled.claude_sessions["s1"].context_remaining_pct, Some(64));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn quota_window_expired_reset_treats_old_percentage_as_unknown() {
        let now = 1_800_010_000;
        let expired = QuotaWindow::from_used_pct(86.0, Some(now - 60), Some(300));
        assert!(expired.is_expired(now));
        assert_eq!(expired.effective_remaining_pct(now), None);

        let active = QuotaWindow::from_used_pct(40.0, Some(now + 1200), Some(300));
        assert!(!active.is_expired(now));
        assert_eq!(active.effective_remaining_pct(now), Some(60));

        assert_eq!(format_age_short_tr(now - 30, now), "az önce");
        assert_eq!(format_age_short_tr(now - 12 * 60, now), "12 dk önce");
        assert_eq!(format_age_short_tr(now - 3 * 3600, now), "3 sa önce");
        assert_eq!(format_age_short_tr(now - 2 * 86_400, now), "2 gün önce");
    }

    #[test]
    fn tracker_preserves_seeded_cache_when_status_dir_empty_and_force_rescan_picks_up_disk() {
        let dir = temp_fixture_dir("tracker-seed");
        let status_dir = dir.join("status");
        fs::create_dir_all(&status_dir).unwrap();

        let mut tracker = LocalUsageTracker::new(status_dir.clone(), None, None);
        let seeded_claude = ClaudeQuotaSummary {
            five_hour: Some(QuotaWindow::from_used_pct(30.0, Some(1_800_050_000), Some(300))),
            seven_day: None,
            updated_at_epoch: Some(1_800_000_000),
        };
        tracker.seed_cached(Some(seeded_claude.clone()), None);
        // Initial poll with empty status_dir keeps seeded cached Claude quota.
        let _ = tracker.poll_local();
        assert_eq!(tracker.current().claude_quota.as_ref(), Some(&seeded_claude));

        // Newer disk statusLine snapshot overrides the seeded cache on force_rescan_local.
        fs::write(
            status_dir.join("s1.json"),
            r#"{"updated_at":1800000500,"rate_limits":{"five_hour":{"used_percentage":45,"resets_at":1800050000}}}"#,
        )
        .unwrap();
        let updated = tracker
            .force_rescan_local()
            .expect("force rescan should detect newer disk file");
        assert_eq!(
            updated
                .claude_quota
                .as_ref()
                .and_then(|q| q.five_hour.as_ref())
                .and_then(|w| w.remaining_pct),
            Some(55)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn agy_fake_command_maps_not_found_unauthorized_and_empty_distinctly() {
        let dir = temp_fixture_dir("agy-err-map");

        let not_found = fetch_agy_usage_with_command(
            &dir.join("does-not-exist-agy.exe"),
            &["usage", "--json"],
            Duration::from_secs(2),
            Some(1_800_000_000),
        );
        assert_eq!(not_found, Err(AgyFetchError::BinaryNotFound));

        let unauth = dir.join("fake_agy_unauth.cmd");
        fs::write(&unauth, "@echo off\r\necho Error: not logged in 1>&2\r\nexit /b 1\r\n").unwrap();
        let unauth_str = unauth.to_string_lossy().into_owned();
        let err_unauth = fetch_agy_usage_with_command(
            Path::new("cmd.exe"),
            &["/C", &unauth_str],
            Duration::from_secs(2),
            Some(1_800_000_000),
        );
        assert_eq!(err_unauth, Err(AgyFetchError::Unauthorized));

        let empty = dir.join("fake_agy_empty.cmd");
        fs::write(
            &empty,
            "@echo off\r\necho {\"status\":\"SUCCESS\",\"command\":{\"name\":\"usage\",\"data\":{\"groups\":[]}}}\r\n",
        )
        .unwrap();
        let empty_str = empty.to_string_lossy().into_owned();
        let err_empty = fetch_agy_usage_with_command(
            Path::new("cmd.exe"),
            &["/C", &empty_str],
            Duration::from_secs(2),
            Some(1_800_000_000),
        );
        assert_eq!(err_empty, Err(AgyFetchError::NoData));

        let quota_429 = dir.join("fake_agy_429.cmd");
        fs::write(
            &quota_429,
            "@echo off\r\necho Error: HTTP 429 Individual quota reached 1>&2\r\nexit /b 1\r\n",
        )
        .unwrap();
        let quota_429_str = quota_429.to_string_lossy().into_owned();
        let err_429 = fetch_agy_usage_with_command(
            Path::new("cmd.exe"),
            &["/C", &quota_429_str],
            Duration::from_secs(2),
            Some(1_800_000_000),
        );
        assert_eq!(err_429, Err(AgyFetchError::QuotaReached));
        assert_eq!(
            AgyFetchError::QuotaReached.user_hint_tr(),
            "agy kotası doldu · yenilenmesini bekle"
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
