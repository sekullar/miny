use std::{
    env, fs,
    io::Write,
    path::PathBuf,
    process::{Command, Stdio},
    thread,
    time::{SystemTime, UNIX_EPOCH},
};

fn test_localappdata(tag: &str) -> (PathBuf, PathBuf) {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let local = env::temp_dir().join(format!(
        "miny-status-cli-{tag}-{}-{nanos}",
        std::process::id()
    ));
    let status_dir = local.join("Miny").join("status");
    fs::create_dir_all(&status_dir).expect("create temp status dir");
    (local, status_dir)
}

#[test]
fn cli_binary_projects_allowlist_atomically_and_drops_canary_and_stdin_session_id() {
    let (local, status_dir) = test_localappdata("single");
    let exe = env!("CARGO_BIN_EXE_miny-status");
    let payload = r#"{
        "session_id": "00000000-0000-0000-0000-000000000099",
        "transcript_path": "C:\\Users\\test\\proj\\CANARY_CLI_PATH.jsonl",
        "cwd": "C:\\Users\\test\\proj\\CANARY_CLI_CWD",
        "workspace": {"current_dir": "C:\\Users\\test\\proj"},
        "cost": {"total_cost_usd": 0.42},
        "secret_prompt": "CANARY_CLI_PROMPT_731",
        "model": {"id": "claude-synth", "display_name": "Sonnet Synth"},
        "context_window": {"remaining_percentage": 88, "total_input_tokens": 50000},
        "rate_limits": {"five_hour": {"used_percentage": 25, "resets_at": 1800001200}}
    }"#;

    let mut child = Command::new(exe)
        .args(["--session", "s42"])
        .env("LOCALAPPDATA", &local)
        .env_remove("MINY_STATUS_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn miny-status");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(payload.as_bytes())
        .expect("write stdin");
    let output = child.wait_with_output().expect("wait output");
    assert!(
        output.status.success(),
        "stderr: {:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stdout.is_empty(), "stdout should be empty");

    // Must write under `--session s42`, NOT stdin's session_id.
    let target = status_dir.join("s42.json");
    assert!(target.is_file());
    assert!(
        !status_dir
            .join("00000000-0000-0000-0000-000000000099.json")
            .exists()
    );

    let saved = fs::read_to_string(&target).expect("read saved status json");
    assert!(saved.contains("\"updated_at\":"));
    assert!(saved.contains("\"remaining_percentage\":88"));
    assert!(saved.contains("\"used_percentage\":25"));
    assert!(saved.contains("\"resets_at\":1800001200"));
    assert!(saved.contains("\"display_name\":\"Sonnet Synth\""));

    // Forbidden fields and CANARY strings must NEVER appear in saved file or stderr.
    for forbidden in [
        "CANARY",
        "session_id",
        "00000000-0000-0000-0000-000000000099",
        "transcript_path",
        "cwd",
        "workspace",
        "cost",
        "secret_prompt",
    ] {
        assert!(
            !saved.contains(forbidden),
            "forbidden token `{forbidden}` leaked into status file: {saved}"
        );
    }

    let _ = fs::remove_dir_all(&local);
}

#[test]
fn cli_binary_rejects_oversized_broken_and_out_of_bounds_dir_without_overwriting() {
    let (local, status_dir) = test_localappdata("robust");
    let exe = env!("CARGO_BIN_EXE_miny-status");

    // Seed a good file first.
    let good = r#"{"context_window":{"remaining_percentage":73},"rate_limits":{"five_hour":{"used_percentage":15,"resets_at":1800002000}}}"#;
    let mut seed = Command::new(exe)
        .args(["--session", "s1"])
        .env("LOCALAPPDATA", &local)
        .env_remove("MINY_STATUS_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn seed");
    seed.stdin.as_mut().unwrap().write_all(good.as_bytes()).unwrap();
    assert!(seed.wait_with_output().unwrap().status.success());

    let target = status_dir.join("s1.json");
    let good_before = fs::read_to_string(&target).expect("good before");

    // 1. Truncated/broken JSON with CANARY must fail and preserve good file.
    let mut bad = Command::new(exe)
        .args(["--session", "s1"])
        .env("LOCALAPPDATA", &local)
        .env_remove("MINY_STATUS_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn broken");
    bad.stdin
        .as_mut()
        .unwrap()
        .write_all(br#"{"context_window":{"remaining_percentage":1},"x":"CANARY_ERR_LEAK"#)
        .unwrap();
    let bad_out = bad.wait_with_output().unwrap();
    assert!(!bad_out.status.success(), "broken JSON must exit non-zero");
    assert!(
        !String::from_utf8_lossy(&bad_out.stderr).contains("CANARY"),
        "stderr must never echo CANARY"
    );
    assert_eq!(fs::read_to_string(&target).unwrap(), good_before);

    // 2. Oversized (> 512 KiB) payload must fail and preserve good file.
    let mut huge = Vec::with_capacity(512 * 1024 + 256);
    huge.extend_from_slice(br#"{"pad":""#);
    huge.resize(512 * 1024 + 128, b'z');
    huge.extend_from_slice(br#""}"#);
    let mut over = Command::new(exe)
        .args(["--session", "s1"])
        .env("LOCALAPPDATA", &local)
        .env_remove("MINY_STATUS_DIR")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn oversized");
    over.stdin.as_mut().unwrap().write_all(&huge).unwrap();
    let over_out = over.wait_with_output().unwrap();
    assert!(!over_out.status.success(), "oversized stdin must exit non-zero");
    assert_eq!(fs::read_to_string(&target).unwrap(), good_before);

    // 3. Out-of-bounds `--dir` and `MINY_STATUS_DIR` must fail without creating files outside base.
    let outside = local.join("escaped");
    for (extra_args, env_override) in [
        (vec!["--session", "s1", "--dir", ".."], None),
        (
            vec!["--session", "s1", "--dir", r"\\server\share\status"],
            None,
        ),
        (
            vec!["--session", "s1"],
            Some(outside.as_os_str()),
        ),
    ] {
        let mut cmd = Command::new(exe);
        cmd.args(&extra_args)
            .env("LOCALAPPDATA", &local)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(ov) = env_override {
            cmd.env("MINY_STATUS_DIR", ov);
        } else {
            cmd.env_remove("MINY_STATUS_DIR");
        }
        let mut child = cmd.spawn().expect("spawn dir escape");
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(good.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            !out.status.success(),
            "disallowed dir override ({extra_args:?}, {env_override:?}) must fail"
        );
    }
    assert!(!outside.exists(), "must not create escaped directory");

    let _ = fs::remove_dir_all(&local);
}

#[test]
fn cli_binary_handles_parallel_processes_targeting_same_session() {
    let (local, status_dir) = test_localappdata("parallel-proc");
    let sub_dir = status_dir.join("sub");
    let exe = env!("CARGO_BIN_EXE_miny-status");
    let mut handles = Vec::new();
    for worker in 0..6usize {
        let local_clone = local.clone();
        let sub_clone = sub_dir.clone();
        let exe_path = exe.to_owned();
        handles.push(thread::spawn(move || {
            for round in 0..4usize {
                let payload = format!(
                    r#"{{"session_id":"CANARY_PROC_{worker}","worker":{worker},"round":{round},"context_window":{{"remaining_percentage":{}}}}}"#,
                    50 + round
                );
                let mut child = Command::new(&exe_path)
                    .args(["--session", "s99", "--dir"])
                    .arg(&sub_clone)
                    .env("LOCALAPPDATA", &local_clone)
                    .env_remove("MINY_STATUS_DIR")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .expect("spawn miny-status");
                child
                    .stdin
                    .as_mut()
                    .unwrap()
                    .write_all(payload.as_bytes())
                    .expect("write stdin");
                let out = child.wait_with_output().expect("wait child");
                assert!(
                    out.status.success(),
                    "stderr: {:?}",
                    String::from_utf8_lossy(&out.stderr)
                );
            }
        }));
    }
    for h in handles {
        h.join().expect("worker joined");
    }

    let final_content = fs::read_to_string(sub_dir.join("s99.json")).expect("read s99.json");
    assert!(final_content.starts_with('{') && final_content.ends_with('}'));
    assert!(final_content.contains("\"remaining_percentage\":"));
    assert!(!final_content.contains("CANARY"));
    assert!(!final_content.contains("session_id"));
    let tmp_count = fs::read_dir(&sub_dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .count();
    assert_eq!(tmp_count, 0, "no temporary files should remain");
    let _ = fs::remove_dir_all(&local);
}
