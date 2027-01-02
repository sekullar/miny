//! Zero-dependency state persistence (`state.json`) and Claude MCP list/config helpers for Miny.

pub mod json;
pub mod mcp;
pub mod state;

pub use json::{JsonError, JsonScanner, ScanStats, quote_string};
pub use mcp::{
    ClaudeMcpLaunch, DEFAULT_MCP_TEMP_MAX_AGE, MAX_CLAUDE_CONFIG_BYTES, McpError, McpRuntimeHint,
    McpScope, McpServerSummary, McpTransport, ProcessStatus, claude_mcp_temp_file, cleanup_stale_mcp_configs,
    cleanup_stale_mcp_configs_with, cleanup_stale_mcp_configs_with_clock,
    default_claude_config_path, default_mcp_temp_dir, prepare_claude_mcp_args, process_has_ended,
    read_claude_mcp_runtime_hints, read_claude_mcp_servers, read_default_claude_mcp_runtime_hints,
    read_default_claude_mcp_servers, scan_claude_mcp_runtime_hints, scan_claude_mcp_servers,
    scan_claude_mcp_servers_with_stats,
};
pub use state::{
    AppSettings, AppState, DEFAULT_SAVE_DEBOUNCE, FONT_SCALE_OPTIONS_PCT, MAX_STATE_FILE_BYTES,
    PersistedAgent, PersistedAgyGroup, PersistedAgyGroupKind, PersistedAgyPlan, PersistedAgyQuota,
    PersistedClaudeQuota, PersistedColorTheme, PersistedQuotaCache, PersistedQuotaDisplayMode,
    PersistedQuotaWindow, PersistedSession, PersistedViewMode, RAM_THRESHOLD_OPTIONS_MB,
    RecentSession, SCROLL_SPEED_OPTIONS_PCT, STATE_SCHEMA_VERSION, StateError, StateLoadOutcome,
    StateSaver, WindowPlacement, default_state_path, deserialize_state, load_state,
    save_state_atomic, serialize_state, write_atomic,
};

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        env, fs,
        path::{Path, PathBuf},
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    fn unique_test_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = env::temp_dir().join(format!(
            "miny-ade-state-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn mcp_scanner_extracts_only_name_type_and_basename_skipping_canaries_without_allocation() {
        let project_cwd = Path::new(r"C:\Users\dev\projeler\sentinel-hub");

        // 1. Minimal fixture: only allowlisted fields (global + matching project override).
        let minimal = r#"{
            "mcpServers": {
                "filesystem": {
                    "type": "stdio",
                    "command": "npx.cmd"
                },
                "remote-api": {
                    "type": "http"
                }
            },
            "projects": {
                "C:/Users/dev/projeler/sentinel-hub": {
                    "mcpServers": {
                        "proj-db": {
                            "command": "mcp-postgres.exe"
                        },
                        "remote-api": {
                            "type": "sse"
                        }
                    }
                }
            }
        }"#;

        let (min_list, min_stats) =
            scan_claude_mcp_servers_with_stats(minimal, Some(project_cwd)).expect("minimal scan");
        assert_eq!(min_list.len(), 3);
        assert_eq!(min_list[0].name, "filesystem");
        assert_eq!(min_list[0].transport, McpTransport::Stdio);
        assert_eq!(min_list[0].command_basename.as_deref(), Some("npx.cmd"));
        assert_eq!(min_list[0].scope, McpScope::Global);

        assert_eq!(min_list[1].name, "proj-db");
        assert_eq!(min_list[1].transport, McpTransport::Stdio);
        assert_eq!(
            min_list[1].command_basename.as_deref(),
            Some("mcp-postgres.exe")
        );
        assert_eq!(min_list[1].scope, McpScope::Project);

        assert_eq!(min_list[2].name, "remote-api");
        assert_eq!(min_list[2].transport, McpTransport::Sse);
        assert_eq!(min_list[2].command_basename, None);
        assert_eq!(min_list[2].scope, McpScope::Project);
        // 4 server entries parsed (global filesystem, global remote-api, proj proj-db, proj remote-api)
        // + 2 command basenames = 6 allocated strings; 0 skipped strings/containers.
        assert_eq!(min_stats.allocated_strings, 6);
        assert_eq!(min_stats.skipped_strings, 0);
        assert_eq!(min_stats.skipped_containers, 0);

        // 2. CANARY-laden fixture: same allowlisted metadata + sensitive secrets everywhere.
        let canaries = [
            "CANARY_SECRET_DIR_PREFIX_701",
            "CANARY_API_KEY_ENV_702",
            "CANARY_BEARER_HEADER_703",
            "CANARY_SECRET_URL_TOKEN_704",
            "CANARY_SENSITIVE_ARG_705",
            "CANARY_OAUTH_EMAIL_706",
            "CANARY_USER_ID_707",
            "CANARY_CHAT_HISTORY_708",
            "CANARY_OTHER_PROJECT_MCP_709",
            "CANARY_OTHER_PROJECT_CMD_710",
            "CANARY_DB_PASSWORD_711",
        ];

        let with_canaries = r#"{
            "userID": "CANARY_USER_ID_707",
            "oauthAccount": {
                "emailAddress": "CANARY_OAUTH_EMAIL_706",
                "tokens": ["tok1", "tok2"]
            },
            "mcpServers": {
                "filesystem": {
                    "type": "stdio",
                    "command": "C:\\CANARY_SECRET_DIR_PREFIX_701\\nodejs\\npx.cmd",
                    "args": ["-y", "CANARY_SENSITIVE_ARG_705"],
                    "env": {
                        "API_KEY": "CANARY_API_KEY_ENV_702"
                    }
                },
                "remote-api": {
                    "type": "http",
                    "url": "https://api.example.invalid/mcp?key=CANARY_SECRET_URL_TOKEN_704",
                    "headers": {
                        "Authorization": "Bearer CANARY_BEARER_HEADER_703"
                    }
                }
            },
            "projects": {
                "C:/Users/dev/projeler/sentinel-hub": {
                    "history": ["CANARY_CHAT_HISTORY_708"],
                    "mcpServers": {
                        "proj-db": {
                            "command": "/opt/CANARY_SECRET_DIR_PREFIX_701/bin/mcp-postgres.exe",
                            "env": {
                                "PGPASSWORD": "CANARY_DB_PASSWORD_711"
                            }
                        },
                        "remote-api": {
                            "type": "sse",
                            "url": "https://proj.example.invalid/CANARY_SECRET_URL_TOKEN_704",
                            "headers": {
                                "X-Secret": "CANARY_BEARER_HEADER_703"
                            }
                        }
                    }
                },
                "C:/Users/dev/projeler/other-repo": {
                    "mcpServers": {
                        "CANARY_OTHER_PROJECT_MCP_709": {
                            "command": "CANARY_OTHER_PROJECT_CMD_710.exe"
                        }
                    }
                }
            }
        }"#;

        let (canary_list, canary_stats) =
            scan_claude_mcp_servers_with_stats(with_canaries, Some(project_cwd))
                .expect("canary scan");

        // Output MUST be byte-for-byte identical to the minimal fixture!
        assert_eq!(canary_list, min_list);
        // ZERO additional heap String allocations caused by all CANARY fields!
        assert_eq!(
            canary_stats.allocated_strings, min_stats.allocated_strings,
            "CANARY fields must not allocate any Strings"
        );
        assert!(
            canary_stats.skipped_strings >= min_stats.skipped_strings + 15,
            "expected CANARY strings to be skipped in-place, got {:?}",
            canary_stats
        );
        assert!(
            canary_stats.skipped_containers >= min_stats.skipped_containers + 8,
            "expected CANARY containers to be skipped in-place, got {:?}",
            canary_stats
        );

        let debug_dump = format!(
            "{:?} | {:?}",
            canary_list,
            canary_list
                .iter()
                .map(McpServerSummary::detail_label)
                .collect::<Vec<_>>()
        );
        for canary in canaries {
            assert!(
                !debug_dump.contains(canary),
                "CANARY leaked into MCP summary output: {canary}"
            );
        }

        // Invalid JSON error must NEVER echo input content.
        let bad_err = scan_claude_mcp_servers(r#"{"secret":"CANARY_ERR_LEAK_712""#, None)
            .expect_err("truncated JSON should error");
        let err_text = format!("{bad_err} | {bad_err:?}");
        assert!(!err_text.contains("CANARY_ERR_LEAK_712"));
    }

    #[test]
    fn mcp_temp_config_writer_handles_empty_selection_project_override_conflicts_and_sweep() {
        let dir = unique_test_dir("mcp-writer");
        let spaced_tmp = dir.join("Ad Soyad").join("Miny Tmp");
        let claude_cfg = dir.join("fake-claude.json");
        let cwd = Path::new(r"C:\Projeler\Miny App");

        fs::write(
            &claude_cfg,
            r#"{
                "oauthAccount": { "token": "SHOULD_NEVER_COPY" },
                "mcpServers": {
                    "alpha": {
                        "type": "stdio",
                        "command": "alpha.exe",
                        "env": { "ALPHA_SECRET": "val-a" }
                    },
                    "beta": {
                        "type": "http",
                        "url": "https://global.invalid/beta",
                        "headers": { "X-Key": "global-b" }
                    },
                    "unselected": {
                        "type": "stdio",
                        "command": "heavy.exe",
                        "env": { "UNSELECTED_SECRET": "must-not-appear" }
                    }
                },
                "projects": {
                    "C:/Projeler/Miny App": {
                        "mcpServers": {
                            "beta": {
                                "type": "http",
                                "url": "https://project.invalid/beta",
                                "headers": { "X-Key": "project-b" }
                            }
                        }
                    }
                }
            }"#,
        )
        .unwrap();

        // 1. Empty selection -> writes {"mcpServers":{}} + --strict-mcp-config.
        let empty = prepare_claude_mcp_args(
            "s1",
            Some(&claude_cfg),
            Some(cwd),
            &spaced_tmp,
            &["--settings".into(), r"C:\tmp\s1.json".into()],
            &[],
        );
        let empty_file = match empty {
            ClaudeMcpLaunch::Applied {
                args,
                temp_file,
                applied_count,
                missing_names,
            } => {
                assert_eq!(applied_count, 0);
                assert!(missing_names.is_empty());
                assert_eq!(args.len(), 5);
                assert_eq!(args[0], "--settings");
                assert_eq!(args[2], "--mcp-config");
                assert_eq!(args[3], temp_file.to_string_lossy());
                assert_eq!(args[4], "--strict-mcp-config");
                assert_eq!(
                    fs::read_to_string(&temp_file).unwrap(),
                    r#"{"mcpServers":{}}"#
                );
                temp_file
            }
            other => panic!("expected Applied, got {other:?}"),
        };

        // 2. Selected ["alpha", "beta"] -> copies ONLY selected defs (project overrides global),
        //    excludes unselected servers and oauthAccount.
        let selected = prepare_claude_mcp_args(
            "s1",
            Some(&claude_cfg),
            Some(cwd),
            &spaced_tmp,
            &["--continue".into()],
            &["alpha".into(), "beta".into()],
        );
        let sel_file = match selected {
            ClaudeMcpLaunch::Applied {
                args,
                temp_file,
                applied_count,
                missing_names,
            } => {
                assert_eq!(applied_count, 2);
                assert!(missing_names.is_empty());
                assert_eq!(args[0], "--continue");
                assert_eq!(args[1], "--mcp-config");
                assert_eq!(args[3], "--strict-mcp-config");
                let text = fs::read_to_string(&temp_file).unwrap();
                assert!(text.contains("ALPHA_SECRET"));
                assert!(text.contains("https://project.invalid/beta"));
                assert!(!text.contains("https://global.invalid/beta"));
                assert!(!text.contains("UNSELECTED_SECRET"));
                assert!(!text.contains("SHOULD_NEVER_COPY"));
                // Verify generated config itself is valid JSON via scanner.
                let mut sc = JsonScanner::new(&text);
                sc.skip_value(0).expect("valid JSON");
                sc.finish().expect("no trailing bytes");
                temp_file
            }
            other => panic!("expected Applied, got {other:?}"),
        };

        // 3. Conflict preservation when user already passed --mcp-config or --strict-mcp-config.
        let user_args = vec!["--mcp-config".into(), r"C:\user\custom-mcp.json".into()];
        let conflict = prepare_claude_mcp_args(
            "s2",
            Some(&claude_cfg),
            Some(cwd),
            &spaced_tmp,
            &user_args,
            &["alpha".into()],
        );
        assert!(matches!(
            conflict,
            ClaudeMcpLaunch::UserMcpConfigPreserved { args, .. } if args == user_args
        ));

        // 4. Stale sweeper removes dead PID files, keeps live PID and unrelated files.
        let dead_file = spaced_tmp.join("claude-mcp-s9-pid99999991-0.json");
        let keep_other = spaced_tmp.join("unrelated.json");
        fs::write(&dead_file, b"{}").unwrap();
        fs::write(&keep_other, b"{}").unwrap();

        let removed = cleanup_stale_mcp_configs_with(&spaced_tmp, |pid| pid == std::process::id());
        assert_eq!(removed, 1);
        assert!(!dead_file.exists());
        assert!(empty_file.exists(), "current PID temp file must stay");
        assert!(sel_file.exists(), "current PID temp file must stay");
        assert!(keep_other.exists(), "unrelated file must stay");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_sweeper_handles_pid_reuse_creation_time_and_max_age_limit() {
        let dir = unique_test_dir("mcp-pid-reuse");
        let t0 = UNIX_EPOCH + Duration::from_secs(1_797_700_000);
        let now = t0 + Duration::from_secs(600);
        let max_age = DEFAULT_MCP_TEMP_MAX_AGE;

        let current_pid = 7000u32;
        let current_start = t0 + Duration::from_secs(500);
        let current_start_ms = (current_start
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis()) as u64;

        let sibling_pid = 4242u32;
        let sibling_start = t0 + Duration::from_secs(100);
        let sibling_start_ms = (sibling_start
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis()) as u64;

        let reused_pid = 5151u32;
        let old_reused_start = t0;
        let old_reused_start_ms = (old_reused_start
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis()) as u64;
        // New unrelated process took over PID 5151 AFTER the crashed file was written.
        let new_reused_start = t0 + Duration::from_secs(400);

        let aged_pid = 6161u32;
        let aged_start = now - Duration::from_secs(26 * 3600);
        let aged_start_ms = (aged_start.duration_since(UNIX_EPOCH).unwrap().as_millis()) as u64;

        // 1. Live current-process file -> MUST STAY.
        let own_live = dir.join(format!(
            "claude-mcp-s1-pid{current_pid}-ct{current_start_ms}-0.json"
        ));
        // 2. Old crashed file that happened to have the SAME PID as current_pid, earlier ct -> MUST DELETE.
        let own_reused = dir.join(format!(
            "claude-mcp-s0-pid{current_pid}-ct{old_reused_start_ms}-0.json"
        ));
        // 3. Live sibling Miny file (matching PID + matching ct + fresh) -> MUST STAY.
        let sibling_live = dir.join(format!(
            "claude-mcp-s2-pid{sibling_pid}-ct{sibling_start_ms}-1.json"
        ));
        // 4. Stale PID reuse (new filename with -ct<ms>): PID 5151 is alive, but started later -> MUST DELETE.
        let reused_with_ct = dir.join(format!(
            "claude-mcp-s3-pid{reused_pid}-ct{old_reused_start_ms}-2.json"
        ));
        // 5. Stale PID reuse (legacy filename without -ct): PID 5151 started AFTER file creation -> MUST DELETE.
        let reused_legacy = dir.join(format!("claude-mcp-s4-pid{reused_pid}-3.json"));
        // 6. Aged-out file (>= 24h old): PID 6161 is STILL alive with matching ct, but file is 25h old -> MUST DELETE.
        let aged_out = dir.join(format!(
            "claude-mcp-s5-pid{aged_pid}-ct{aged_start_ms}-4.json"
        ));
        // 7. Just under 24h (23h 58m) with live matching PID started before file -> MUST STAY.
        let almost_aged_pid = 6262u32;
        let almost_aged_file_time = now - Duration::from_secs(24 * 3600 - 120);
        let almost_aged_start = almost_aged_file_time - Duration::from_secs(30);
        let almost_aged_start_ms = (almost_aged_start
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis()) as u64;
        let almost_aged = dir.join(format!(
            "claude-mcp-s6-pid{almost_aged_pid}-ct{almost_aged_start_ms}-5.json"
        ));
        // 8. Dead PID -> MUST DELETE.
        let dead_pid_file = dir.join("claude-mcp-s7-pid99999-6.json");
        // 9. Malformed claude-mcp-*.json without -pid -> MUST DELETE.
        let malformed = dir.join("claude-mcp-broken.json");
        // 10. Unrelated file -> MUST STAY.
        let unrelated = dir.join("keep-me.json");

        for p in [
            &own_live,
            &own_reused,
            &sibling_live,
            &reused_with_ct,
            &reused_legacy,
            &aged_out,
            &almost_aged,
            &dead_pid_file,
            &malformed,
            &unrelated,
        ] {
            fs::write(p, b"{}").unwrap();
        }

        let removed = cleanup_stale_mcp_configs_with_clock(
            &dir,
            now,
            max_age,
            current_pid,
            Some(current_start),
            |pid| match pid {
                p if p == sibling_pid => ProcessStatus::Alive {
                    start_time: Some(sibling_start),
                },
                p if p == reused_pid => ProcessStatus::Alive {
                    start_time: Some(new_reused_start),
                },
                p if p == aged_pid => ProcessStatus::Alive {
                    start_time: Some(aged_start),
                },
                p if p == almost_aged_pid => ProcessStatus::Alive {
                    start_time: Some(almost_aged_start),
                },
                _ => ProcessStatus::Dead,
            },
            |path| {
                if path == own_live {
                    Some(current_start + Duration::from_secs(5))
                } else if path == own_reused {
                    Some(old_reused_start + Duration::from_secs(5))
                } else if path == sibling_live {
                    Some(sibling_start + Duration::from_secs(10))
                } else if path == reused_with_ct || path == reused_legacy {
                    // Written at t0 + 10s, well before PID 5151 was reused at t0 + 400s.
                    Some(t0 + Duration::from_secs(10))
                } else if path == aged_out {
                    Some(now - Duration::from_secs(25 * 3600))
                } else if path == almost_aged {
                    Some(almost_aged_file_time)
                } else {
                    Some(t0 + Duration::from_secs(10))
                }
            },
        );

        assert_eq!(removed, 6);
        assert!(
            own_live.exists(),
            "live current-process temp file must stay"
        );
        assert!(
            sibling_live.exists(),
            "live sibling Miny temp file must stay"
        );
        assert!(
            almost_aged.exists(),
            "file younger than 24h with matching live PID must stay"
        );
        assert!(unrelated.exists(), "unrelated file must stay");

        assert!(
            !own_reused.exists(),
            "old file reusing current PID must be swept"
        );
        assert!(
            !reused_with_ct.exists(),
            "reused PID file with mismatched -ct must be swept"
        );
        assert!(
            !reused_legacy.exists(),
            "legacy reused PID file created before live process start must be swept"
        );
        assert!(
            !aged_out.exists(),
            "file >= 24h old must be swept even when PID is alive"
        );
        assert!(!dead_pid_file.exists(), "dead PID file must be swept");
        assert!(
            !malformed.exists(),
            "malformed claude-mcp-*.json must be swept"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn windows_process_status_reports_current_start_time_and_embeds_it_in_mcp_filename() {
        let now = SystemTime::now();
        let pid = std::process::id();
        let status = mcp::query_process_status(pid);
        match status {
            ProcessStatus::Alive {
                start_time: Some(st),
            } => {
                assert!(st <= now + Duration::from_secs(5));
                let cur = mcp::current_process_start_time().expect("current process start time");
                let diff = st
                    .duration_since(cur)
                    .or_else(|_| cur.duration_since(st))
                    .unwrap_or(Duration::ZERO);
                assert!(diff <= Duration::from_secs(1));
            }
            other => panic!("expected Alive with start_time for current PID, got {other:?}"),
        }
        assert_eq!(mcp::query_process_status(0), ProcessStatus::Dead);

        // Verify newly generated MCP temp filename embeds `-pid<PID>-ct<ms>-`.
        let dir = unique_test_dir("mcp-ct-name");
        let launch = prepare_claude_mcp_args("s1", None, None, &dir, &[], &[]);
        match launch {
            ClaudeMcpLaunch::Applied { temp_file, .. } => {
                let name = temp_file.file_name().unwrap().to_string_lossy();
                assert!(
                    name.contains(&format!("-pid{pid}-ct")),
                    "expected embedded creation time in temp filename, got: {name}"
                );
            }
            other => panic!("expected Applied, got {other:?}"),
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_round_trip_preserves_sessions_tab_order_window_recent_and_6_settings() {
        let dir = unique_test_dir("roundtrip");
        let state_path = dir.join("state.json");

        let original = AppState {
            version: STATE_SCHEMA_VERSION,
            sessions: vec![
                PersistedSession {
                    agent: PersistedAgent::Claude,
                    cwd: r"C:\Users\test\projeler\sentinel-hub".into(),
                    title: "fix/tasklist-cpu".into(),
                    tab_open: true,
                    resume_id: None,
                },
                PersistedSession {
                    agent: PersistedAgent::Codex,
                    cwd: r"C:\Users\test\projeler\viola".into(),
                    title: "ses-odağı".into(),
                    tab_open: false,
                    resume_id: None,
                },
                PersistedSession {
                    agent: PersistedAgent::Agy,
                    cwd: r"C:\Users\test\projeler\Miny".into(),
                    title: "ayar ekranı".into(),
                    tab_open: true,
                    resume_id: None,
                },
            ],
            open_tab_indices: vec![2, 0],
            active_session_index: Some(2),
            window: Some(WindowPlacement {
                x: 120,
                y: 80,
                width: 1440,
                height: 900,
                maximized: false,
                monitor: Some(r"\\.\DISPLAY1".into()),
            }),
            recent_folders: vec![
                r"C:\Users\test\projeler\Miny".into(),
                r"C:\Users\test\projeler\sentinel-hub".into(),
            ],
            settings: AppSettings {
                view_mode: PersistedViewMode::Ministur,
                theme: PersistedColorTheme::Mavi,
                ram_warning_threshold_mb: 2048,
                restore_sessions_on_startup: false,
                terminal_font_scale_pct: 125,
                claude_status_enabled: false,
                agy_auto_refresh_on_startup: false,
                ministur_mascots: true,
                finish_sound: false,
                remote_enabled: false,
                scroll_speed_pct: 150,
                claude_probe_without_message: false,
                quota_display_mode: PersistedQuotaDisplayMode::Remaining,
            },
            recent_sessions: Vec::new(),
            clean_exit: true,
            quota_cache: Some(PersistedQuotaCache {
                claude: Some(PersistedClaudeQuota {
                    five_hour: Some(PersistedQuotaWindow {
                        remaining_pct: 64,
                        resets_at_epoch: Some(1_800_010_000),
                        window_minutes: Some(300),
                    }),
                    seven_day: Some(PersistedQuotaWindow {
                        remaining_pct: 42,
                        resets_at_epoch: Some(1_800_259_200),
                        window_minutes: Some(10_080),
                    }),
                    updated_at_epoch: Some(1_800_000_000),
                }),
                agy: Some(PersistedAgyQuota {
                    plan: PersistedAgyPlan::ProOrUltra,
                    groups: vec![
                        PersistedAgyGroup {
                            kind: PersistedAgyGroupKind::Gemini,
                            five_hour: Some(PersistedQuotaWindow {
                                remaining_pct: 87,
                                resets_at_epoch: Some(1_800_010_800),
                                window_minutes: Some(300),
                            }),
                            weekly: Some(PersistedQuotaWindow {
                                remaining_pct: 89,
                                resets_at_epoch: Some(1_800_432_000),
                                window_minutes: Some(10_080),
                            }),
                        },
                        PersistedAgyGroup {
                            kind: PersistedAgyGroupKind::ClaudeAndGpt,
                            five_hour: Some(PersistedQuotaWindow {
                                remaining_pct: 64,
                                resets_at_epoch: Some(1_800_003_600),
                                window_minutes: Some(300),
                            }),
                            weekly: Some(PersistedQuotaWindow {
                                remaining_pct: 50,
                                resets_at_epoch: Some(1_800_432_000),
                                window_minutes: Some(10_080),
                            }),
                        },
                    ],
                    updated_at_epoch: Some(1_800_000_100),
                }),
            }),
        };

        save_state_atomic(&state_path, &original).expect("atomic save");

        // Verify no leftover .tmp.* files remain in directory.
        let leftover_tmp: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(
            leftover_tmp.is_empty(),
            "leftover tmp files: {leftover_tmp:?}"
        );

        // Verify UTF-8 without BOM.
        let raw_bytes = fs::read(&state_path).unwrap();
        assert!(!raw_bytes.starts_with(&[0xEF, 0xBB, 0xBF]));

        let loaded = load_state(&state_path);
        assert_eq!(loaded, StateLoadOutcome::Loaded(original));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_and_old_version_state_files_are_backed_up_to_dot_bad_without_crashing() {
        let dir = unique_test_dir("corrupt-old");
        let state_path = dir.join("state.json");
        let bad_path = dir.join("state.json.bad");

        // 1. Corrupt JSON -> moved to state.json.bad.
        fs::write(&state_path, "{broken json").unwrap();
        let out1 = load_state(&state_path);
        assert_eq!(
            out1,
            StateLoadOutcome::CorruptBackedUp {
                backup_path: bad_path.clone()
            }
        );
        assert!(!state_path.exists());
        assert_eq!(fs::read_to_string(&bad_path).unwrap(), "{broken json");

        // 2. Old schema version (version: 0) -> moved to state.json.bad.
        let old_json = r#"{"version":0,"sessions":[]}"#;
        fs::write(&state_path, old_json).unwrap();
        let out2 = load_state(&state_path);
        assert_eq!(
            out2,
            StateLoadOutcome::UnsupportedVersionBackedUp {
                found_version: Some(0),
                backup_path: bad_path.clone()
            }
        );
        assert!(!state_path.exists());
        assert_eq!(fs::read_to_string(&bad_path).unwrap(), old_json);

        // 3. Future schema version (version: 99) -> moved to state.json.bad.
        let future_json = r#"{"version":99,"sessions":[]}"#;
        fs::write(&state_path, future_json).unwrap();
        let out3 = load_state(&state_path);
        assert_eq!(
            out3,
            StateLoadOutcome::UnsupportedVersionBackedUp {
                found_version: Some(99),
                backup_path: bad_path.clone()
            }
        );
        assert!(!state_path.exists());
        assert_eq!(fs::read_to_string(&bad_path).unwrap(), future_json);

        // 4. Missing file -> Missing.
        assert_eq!(load_state(&state_path), StateLoadOutcome::Missing);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn state_persistence_canary_leak_test_blocks_secrets_and_unknown_fields() {
        // Input JSON containing valid version 1 data plus injected sensitive CANARY fields
        // (chat content, tokens, env, MCP env) that are NOT part of session title or cwd.
        let injected = r#"{
            "version": 1,
            "chat_content": "CANARY_CHAT_BODY_801",
            "auth_token": "CANARY_AUTH_TOKEN_802",
            "env": { "SECRET_KEY": "CANARY_ENV_SECRET_803" },
            "mcp_env": { "API_KEY": "CANARY_MCP_ENV_804" },
            "sessions": [
                {
                    "agent": "claude",
                    "cwd": "C:\\Users\\test\\proj",
                    "title": "normal-title",
                    "tab_open": true,
                    "transcript": "CANARY_TRANSCRIPT_805",
                    "mcp_config": { "env": { "TOK": "CANARY_SESSION_MCP_806" } }
                }
            ],
            "open_tab_indices": [0],
            "active_session_index": 0,
            "window": null,
            "recent_folders": ["C:\\Users\\test\\proj"],
            "settings": {
                "view_mode": "code",
                "ram_warning_threshold_mb": 1536,
                "restore_sessions_on_startup": true,
                "terminal_font_scale_pct": 100,
                "claude_status_enabled": true,
                "agy_auto_refresh_on_startup": true,
                "secret_setting": "CANARY_SETTING_807"
            },
            "quota_cache": {
                "email": "CANARY_QUOTA_EMAIL_808@example.invalid",
                "account_id": "CANARY_QUOTA_ACCOUNT_809",
                "claude": {
                    "session_id": "CANARY_CLAUDE_SID_810",
                    "five_hour": {"remaining_pct": 72, "resets_at_epoch": 1800010000, "window_minutes": 300, "token": "CANARY_WIN_TOK_811"},
                    "seven_day": null,
                    "updated_at_epoch": 1800000000
                },
                "agy": {
                    "plan": "pro_or_ultra",
                    "user": "CANARY_AGY_USER_812",
                    "groups": [
                        {
                            "kind": "gemini",
                            "raw_name": "CANARY_AGY_GROUP_813",
                            "five_hour": {"remaining_pct": 80, "resets_at_epoch": 1800010800, "window_minutes": 300},
                            "weekly": null
                        }
                    ],
                    "updated_at_epoch": 1800000050
                }
            }
        }"#;

        let parsed = deserialize_state(injected).expect("allowlisted fields parse cleanly");
        let reserialized = serialize_state(&parsed);

        for canary in [
            "CANARY_CHAT_BODY_801",
            "CANARY_AUTH_TOKEN_802",
            "CANARY_ENV_SECRET_803",
            "CANARY_MCP_ENV_804",
            "CANARY_TRANSCRIPT_805",
            "CANARY_SESSION_MCP_806",
            "CANARY_SETTING_807",
            "CANARY_QUOTA_EMAIL_808",
            "CANARY_QUOTA_ACCOUNT_809",
            "CANARY_CLAUDE_SID_810",
            "CANARY_WIN_TOK_811",
            "CANARY_AGY_USER_812",
            "CANARY_AGY_GROUP_813",
            "chat_content",
            "auth_token",
            "mcp_env",
            "transcript",
            "account_id",
        ] {
            assert!(
                !reserialized.contains(canary),
                "CANARY or forbidden key leaked into state.json: {canary}"
            );
        }
        assert!(reserialized.contains("normal-title"));
        assert!(reserialized.contains("\"version\": 1"));
        assert!(parsed.quota_cache.is_some());
        assert_eq!(
            parsed
                .quota_cache
                .as_ref()
                .and_then(|c| c.claude.as_ref())
                .and_then(|cl| cl.five_hour)
                .map(|w| w.remaining_pct),
            Some(72)
        );

        // Legacy v1 state.json without quota_cache still loads cleanly.
        let legacy_v1 = r#"{"version":1,"sessions":[],"open_tab_indices":[],"active_session_index":null,"window":null,"recent_folders":[],"settings":{"view_mode":"code","ram_warning_threshold_mb":1536,"restore_sessions_on_startup":true,"terminal_font_scale_pct":100,"claude_status_enabled":true,"agy_auto_refresh_on_startup":true}}"#;
        let legacy_parsed = deserialize_state(legacy_v1).expect("legacy v1 loads cleanly");
        assert!(legacy_parsed.quota_cache.is_none());
    }

    #[test]
    fn state_saver_debounces_bursts_skips_idle_and_flushes_on_exit() {
        let dir = unique_test_dir("debounce");
        let state_path = dir.join("state.json");
        let t0 = Instant::now();
        let mut saver = StateSaver::new(state_path.clone(), Duration::from_secs(2), 0);

        // Clean revision -> no due instant, zero writes.
        assert_eq!(saver.next_flush_due(0, t0), None);
        assert!(!saver.flush_if_due(0, t0, AppState::default).unwrap());
        assert_eq!(saver.write_count(), 0);

        // Rapid burst of revisions 1, 2, 3 within 1 second -> still 0 writes before debounce elapses.
        assert!(saver.next_flush_due(1, t0).is_some());
        assert!(
            !saver
                .flush_if_due(1, t0 + Duration::from_millis(500), AppState::default)
                .unwrap()
        );
        assert!(
            !saver
                .flush_if_due(2, t0 + Duration::from_millis(1200), AppState::default)
                .unwrap()
        );
        assert!(
            !saver
                .flush_if_due(3, t0 + Duration::from_millis(1900), AppState::default)
                .unwrap()
        );
        assert_eq!(saver.write_count(), 0);

        // After debounce window (t0 + 2s) -> coalesced into a SINGLE atomic write!
        let mut state_v3 = AppState::default();
        state_v3.settings.ram_warning_threshold_mb = 2048;
        assert!(
            saver
                .flush_if_due(3, t0 + Duration::from_secs(2), || state_v3.clone())
                .unwrap()
        );
        assert_eq!(saver.write_count(), 1);
        assert_eq!(saver.next_flush_due(3, t0 + Duration::from_secs(5)), None);

        // Revision bumped but serialized content identical -> skips redundant disk write!
        assert!(!saver.flush_now(4, || state_v3.clone()).unwrap());
        assert_eq!(saver.write_count(), 1);

        // Final change flushed immediately on exit via flush_now.
        let mut state_v5 = state_v3;
        state_v5.settings.view_mode = PersistedViewMode::Ministur;
        assert!(saver.flush_now(5, || state_v5.clone()).unwrap());
        assert_eq!(saver.write_count(), 2);
        assert_eq!(load_state(&state_path), StateLoadOutcome::Loaded(state_v5));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recent_sessions_round_trip_with_privacy_allowlist() {
        let state = AppState {
            recent_sessions: vec![RecentSession {
                agent: PersistedAgent::Claude,
                cwd: r"C:\work\synthetic".into(),
                title: "synthetic title".into(),
                closed_at: 1234,
                resume_id: None,
            }],
            clean_exit: false,
            ..AppState::default()
        };
        let json = serialize_state(&state);
        assert!(json.contains("\"recent_sessions\""));
        assert!(json.contains("\"clean_exit\": false"));
        assert_eq!(deserialize_state(&json).unwrap(), state);
        let injected = json.replacen("\"recent_sessions\": [", "\"recent_sessions\": [{\"agent\":\"claude\",\"cwd\":\"C:\\\\safe\",\"title\":\"safe\",\"closed_at\":1,\"transcript\":\"CANARY_RECENT_921\"},", 1);
        let output = serialize_state(&deserialize_state(&injected).unwrap());
        assert!(!output.contains("CANARY_RECENT_921"));
        assert!(!output.contains("transcript"));
    }

    #[test]
    fn legacy_state_without_theme_defaults_to_nane_and_round_trips_all_six_themes() {
        let legacy_json = r#"{
            "version": 1,
            "sessions": [],
            "open_tab_indices": [],
            "active_session_index": null,
            "window": null,
            "recent_folders": [],
            "settings": {
                "view_mode": "code",
                "ram_warning_threshold_mb": 1536,
                "restore_sessions_on_startup": true,
                "terminal_font_scale_pct": 100,
                "claude_status_enabled": true,
                "agy_auto_refresh_on_startup": true
            }
        }"#;
        let parsed = deserialize_state(legacy_json).expect("legacy v1 state without theme loads");
        assert_eq!(parsed.settings.theme, PersistedColorTheme::Nane);

        for theme in [
            PersistedColorTheme::Nane,
            PersistedColorTheme::Mavi,
            PersistedColorTheme::Pembe,
            PersistedColorTheme::Kirmizi,
            PersistedColorTheme::Siyah,
            PersistedColorTheme::Beyaz,
        ] {
            let mut st = AppState::default();
            st.settings.theme = theme;
            let json = serialize_state(&st);
            assert!(json.contains(&format!("\"theme\": \"{}\"", theme.as_str())));
            let loaded = deserialize_state(&json).expect("round-trip color theme");
            assert_eq!(loaded.settings.theme, theme);
        }
    }

    #[test]
    fn legacy_state_without_mascots_defaults_false_and_round_trips() {
        let legacy_json = r#"{
            "version": 1,
            "sessions": [],
            "open_tab_indices": [],
            "active_session_index": null,
            "window": null,
            "recent_folders": [],
            "settings": {
                "view_mode": "code",
                "theme": "nane",
                "ram_warning_threshold_mb": 1536,
                "restore_sessions_on_startup": true,
                "terminal_font_scale_pct": 100,
                "claude_status_enabled": true,
                "agy_auto_refresh_on_startup": true
            }
        }"#;
        let parsed = deserialize_state(legacy_json).expect("legacy v1 state without mascots loads");
        assert!(!parsed.settings.ministur_mascots);

        let mut st = AppState::default();
        assert!(!st.settings.ministur_mascots);
        st.settings.ministur_mascots = true;
        let json = serialize_state(&st);
        assert!(json.contains("\"ministur_mascots\": true"));
        let loaded = deserialize_state(&json).expect("round-trip mascots setting");
        assert!(loaded.settings.ministur_mascots);
    }

    #[test]
    fn legacy_state_without_faz13_quota_and_scroll_fields_defaults_cleanly_and_round_trips() {
        // Legacy Phase 8/12 state.json missing scroll_speed_pct, claude_probe_without_message,
        // and quota_display_mode MUST load cleanly with Phase 13 defaults while preserving
        // existing claude_status_enabled & agy_auto_refresh_on_startup values!
        let legacy_json = r#"{
            "version": 1,
            "sessions": [],
            "open_tab_indices": [],
            "active_session_index": null,
            "window": null,
            "recent_folders": [],
            "settings": {
                "view_mode": "code",
                "theme": "mavi",
                "ram_warning_threshold_mb": 2048,
                "restore_sessions_on_startup": false,
                "terminal_font_scale_pct": 110,
                "claude_status_enabled": false,
                "agy_auto_refresh_on_startup": false,
                "ministur_mascots": true
            }
        }"#;
        let parsed = deserialize_state(legacy_json).expect("legacy v1 state loads cleanly");
        assert!(!parsed.settings.claude_status_enabled);
        assert!(!parsed.settings.agy_auto_refresh_on_startup);
        assert_eq!(parsed.settings.scroll_speed_pct, 100);
        assert!(parsed.settings.claude_probe_without_message);
        assert_eq!(
            parsed.settings.quota_display_mode,
            PersistedQuotaDisplayMode::Used
        );

        let mut updated = parsed;
        updated.settings.quota_display_mode = PersistedQuotaDisplayMode::Remaining;
        updated.settings.claude_probe_without_message = false;
        updated.settings.scroll_speed_pct = 200;
        let json = serialize_state(&updated);
        assert!(json.contains("\"quota_display_mode\": \"remaining\""));
        assert!(json.contains("\"claude_probe_without_message\": false"));
        assert!(json.contains("\"scroll_speed_pct\": 200"));
        assert_eq!(deserialize_state(&json).expect("roundtrip"), updated);
    }

    #[test]
    fn mcp_runtime_hints_capture_only_allowlisted_basenames_without_leaking_secrets() {
        let json = r#"{
            "mcpServers": {
                "cmd-wrap": {
                    "type": "stdio",
                    "command": "C:\\Windows\\System32\\cmd.exe",
                    "args": ["/c", "C:\\SECRET_DIR_999\\npx.cmd", "-y", "CANARY_PKG_TOKEN=xyz"]
                },
                "direct-py": {
                    "type": "stdio",
                    "command": "/opt/SECRET_DIR_999/python3",
                    "args": ["--token=CANARY_SECRET_888", "server.py"]
                },
                "custom-bin": {
                    "type": "stdio",
                    "command": "C:\\tools\\my-mcp-server.exe",
                    "args": ["--api-key", "CANARY_KEY_777"]
                },
                "remote-http": {
                    "type": "http",
                    "url": "https://example.invalid/CANARY_URL_666"
                }
            }
        }"#;
        let hints = scan_claude_mcp_runtime_hints(json, None).expect("hints");
        assert_eq!(hints.len(), 4);
        let cmd_wrap = hints.iter().find(|h| h.name == "cmd-wrap").unwrap();
        assert_eq!(cmd_wrap.command_basename.as_deref(), Some("cmd.exe"));
        assert_eq!(cmd_wrap.first_arg_basename.as_deref(), Some("npx.cmd"));

        let direct_py = hints.iter().find(|h| h.name == "direct-py").unwrap();
        assert_eq!(direct_py.command_basename.as_deref(), Some("python3"));
        assert_eq!(direct_py.first_arg_basename, None);

        let custom = hints.iter().find(|h| h.name == "custom-bin").unwrap();
        assert_eq!(
            custom.command_basename.as_deref(),
            Some("my-mcp-server.exe")
        );
        assert_eq!(custom.first_arg_basename, None);

        let dump = format!("{hints:?}");
        for canary in [
            "SECRET_DIR_999",
            "CANARY_PKG_TOKEN",
            "CANARY_SECRET_888",
            "CANARY_KEY_777",
            "CANARY_URL_666",
        ] {
            assert!(!dump.contains(canary), "canary leaked: {canary}");
        }
    }

    #[test]
    fn resume_ids_round_trip_and_unsafe_ids_are_dropped() {
        let id = "0f8fad5b-d9cb-469f-a165-70867728950e";
        let state = AppState {
            sessions: vec![PersistedSession {
                agent: PersistedAgent::Claude,
                cwd: r"C:\work\a".into(),
                title: "Birinci".into(),
                tab_open: true,
                resume_id: Some(id.into()),
            }],
            recent_sessions: vec![RecentSession {
                agent: PersistedAgent::Claude,
                cwd: r"C:\work\a".into(),
                title: "Birinci".into(),
                closed_at: 5,
                resume_id: Some(id.into()),
            }],
            ..AppState::default()
        };
        let json = serialize_state(&state);
        assert!(json.contains(id));
        let back = deserialize_state(&json).expect("loads");
        assert_eq!(back.sessions[0].resume_id.as_deref(), Some(id));
        assert_eq!(back.recent_sessions[0].resume_id.as_deref(), Some(id));
        // A tampered file must never carry shell syntax into a command line.
        let evil = json.replace(id, "x&calc.exe");
        let back = deserialize_state(&evil).expect("still loads");
        assert_eq!(back.sessions[0].resume_id, None);
        assert_eq!(back.recent_sessions[0].resume_id, None);
        // Legacy files (no resume_id at all) keep loading.
        assert!(!serialize_state(&AppState::default()).contains("resume_id"));
    }
}
