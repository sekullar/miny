//! Per-session room launch configuration for Claude, Codex, and agy.
//!
//! `RoomLaunch` owns the temporary files or workspace plugin written for a single
//! room-bound agent session and cleans them up on drop without touching user-level settings.

use std::{
    fmt::Write as _,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use ade_state::{JsonScanner, claude_mcp_temp_file, quote_string, write_atomic};

use crate::AgentKind;

const MAX_MARKER_BYTES: u64 = 16 * 1024;
const MAX_MARKER_PATH_CHARS: usize = 4096;
/// Keep each Codex `-c` TOML value well below Windows `cmd.exe`'s 8191-char command-line cap.
const MAX_CODEX_TOML_VALUE_BYTES: usize = 3500;

const ERR_FOREIGN_PLUGIN: &str = "Bu klasörde miny-room adlı başka bir eklenti var.";
const ERR_OPEN_ROOM: &str = "Bu klasörü başka bir açık oda kullanıyor.";

enum Cleanup {
    None,
    TempFile(PathBuf),
    AgyPlugin {
        cwd: PathBuf,
        key_file: String,
        created_plugins: bool,
        created_agents: bool,
    },
}

/// Lives as long as the session; removes the files it wrote when dropped.
pub struct RoomLaunch {
    args: Vec<String>,
    cleanup: Cleanup,
}

impl RoomLaunch {
    pub fn prepare(
        agent: AgentKind,
        cwd: &Path,
        room_bin: &Path,
        key_file: &Path,
        temp_dir: &Path,
    ) -> Result<RoomLaunch, String> {
        match agent {
            AgentKind::Shell => Err("Kabuk oturumu ortak odaya alınamaz.".to_owned()),
            AgentKind::Claude => prepare_claude(room_bin, key_file, temp_dir),
            AgentKind::Codex => prepare_codex(room_bin, key_file),
            AgentKind::Agy => prepare_agy(cwd, room_bin, key_file),
        }
    }

    pub fn args(&self) -> &[String] {
        &self.args
    }
}

impl Drop for RoomLaunch {
    fn drop(&mut self) {
        match &self.cleanup {
            Cleanup::None => {}
            Cleanup::TempFile(path) => {
                let _ = fs::remove_file(path);
            }
            Cleanup::AgyPlugin {
                cwd,
                key_file,
                created_plugins,
                created_agents,
            } => {
                cleanup_agy_plugin(cwd, Some(key_file.as_str()), *created_plugins, *created_agents);
            }
        }
    }
}

/// Locate the `miny-room` helper executable using the same search order as `miny-status`,
/// overridable via `MINY_ROOM_BIN`.
pub fn resolve_room_bin() -> Option<PathBuf> {
    ade_usage::claude::resolve_helper_bin("miny-room", "MINY_ROOM_BIN")
}

/// Remove a leftover Miny-owned agy plugin in `cwd` if its referenced key file no longer exists.
pub fn remove_leftover(cwd: &Path) {
    let Some(plugin_dir) = existing_real_plugin_dir(cwd) else {
        return;
    };
    let Some(marker) = read_marker(&plugin_dir) else {
        return;
    };
    if key_file_exists(&marker.key_file) {
        return;
    }
    cleanup_agy_plugin(
        cwd,
        Some(&marker.key_file),
        marker.created_plugins,
        marker.created_agents,
    );
}

fn validate_path_str<'a>(path: &'a Path, label: &str) -> Result<&'a str, String> {
    let Some(s) = path.to_str() else {
        return Err(format!("{label} geçerli UTF-8 değil."));
    };
    if s.is_empty() {
        return Err(format!("{label} boş olamaz."));
    }
    if s.chars().any(char::is_control) {
        return Err(format!(
            "{label} komut satırına güvenle aktarılamayan kontrol karakteri içeriyor."
        ));
    }
    Ok(s)
}

fn build_mcp_servers_json(room_bin: &str, key_file: &str) -> String {
    format!(
        "{{\"mcpServers\":{{\"miny_room\":{{\"command\":{},\"args\":[\"--key-file\",{}]}}}}}}",
        quote_string(room_bin),
        quote_string(key_file),
    )
}

fn prepare_claude(room_bin: &Path, key_file: &Path, temp_dir: &Path) -> Result<RoomLaunch, String> {
    let room_bin_str = validate_path_str(room_bin, "Oda programı yolu")?;
    let key_file_str = validate_path_str(key_file, "Anahtar dosyası yolu")?;

    let payload = build_mcp_servers_json(room_bin_str, key_file_str);
    let config_path = claude_mcp_temp_file(temp_dir, "room");
    write_atomic(&config_path, payload.as_bytes())
        .map_err(|_| "Claude oda MCP dosyası yazılamadı.".to_owned())?;

    let config_arg = config_path.to_string_lossy().into_owned();
    Ok(RoomLaunch {
        args: vec![
            "--mcp-config".to_owned(),
            config_arg,
            "--allowedTools".to_owned(),
            "mcp__miny_room".to_owned(),
        ],
        cleanup: Cleanup::TempFile(config_path),
    })
}

/// Encode a path as a TOML 1.0 basic string containing only ASCII characters safe to pass
/// through Windows `cmd.exe /C` and `.cmd` batch wrappers without space splitting, quote-parity
/// inversion, `%VAR%` expansion, `&` command chaining, or OEM codepage mangling.
fn encode_codex_toml_string(path: &Path, label: &str) -> Result<String, String> {
    let raw = validate_path_str(path, label)?;
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        if ch == '\\' {
            out.push_str("\\\\");
        } else if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.' | '/' | ':') {
            out.push(ch);
        } else {
            let code = ch as u32;
            if code <= 0xFFFF {
                let _ = write!(out, "\\u{code:04X}");
            } else {
                let _ = write!(out, "\\U{code:08X}");
            }
        }
        if out.len() > MAX_CODEX_TOML_VALUE_BYTES {
            return Err(format!("{label} Codex komut satırı için çok uzun."));
        }
    }
    out.push('"');
    Ok(out)
}

fn prepare_codex(room_bin: &Path, key_file: &Path) -> Result<RoomLaunch, String> {
    let cmd_toml = encode_codex_toml_string(room_bin, "Oda programı yolu")?;
    let key_toml = encode_codex_toml_string(key_file, "Anahtar dosyası yolu")?;

    Ok(RoomLaunch {
        args: vec![
            "-c".to_owned(),
            format!("mcp_servers.miny_room.command={cmd_toml}"),
            "-c".to_owned(),
            format!("mcp_servers.miny_room.args=[\"--key-file\",{key_toml}]"),
            "-c".to_owned(),
            "check_for_update_on_startup=false".to_owned(),
        ],
        cleanup: Cleanup::None,
    })
}

fn is_reparse_or_symlink(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_dir() && !is_reparse_or_symlink(&m))
}

fn is_real_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !is_reparse_or_symlink(&m))
}

fn existing_real_plugin_dir(cwd: &Path) -> Option<PathBuf> {
    let agents_dir = cwd.join(".agents");
    if !is_real_dir(&agents_dir) {
        return None;
    }
    let plugins_dir = agents_dir.join("plugins");
    if !is_real_dir(&plugins_dir) {
        return None;
    }
    let plugin_dir = plugins_dir.join("miny-room");
    if !is_real_dir(&plugin_dir) {
        return None;
    }
    Some(plugin_dir)
}

struct AgyMarker {
    key_file: String,
    created_plugins: bool,
    created_agents: bool,
}

fn encode_marker(key_file: &str, created_plugins: bool, created_agents: bool) -> String {
    format!(
        "{{\"v\":1,\"key_file\":{},\"created_plugins\":{created_plugins},\"created_agents\":{created_agents}}}",
        quote_string(key_file),
    )
}

fn read_marker(plugin_dir: &Path) -> Option<AgyMarker> {
    let marker_path = plugin_dir.join(".miny");
    let meta = fs::symlink_metadata(&marker_path).ok()?;
    if !meta.is_file() || is_reparse_or_symlink(&meta) || meta.len() > MAX_MARKER_BYTES {
        return None;
    }
    let raw = fs::read_to_string(&marker_path).ok()?;
    let mut scanner = JsonScanner::new(&raw);
    let mut version: Option<u64> = None;
    let mut key_file: Option<String> = None;
    let mut created_plugins = false;
    let mut created_agents = false;

    scanner
        .scan_object(0, |key, sc| match key {
            Some("v") => {
                version = sc.read_u64_or_skip(1)?;
                Ok(true)
            }
            Some("key_file") => {
                key_file = sc.read_bounded_string_or_skip(1, MAX_MARKER_PATH_CHARS)?;
                Ok(true)
            }
            Some("created_plugins") => {
                if let Some(b) = sc.read_bool_or_skip(1)? {
                    created_plugins = b;
                }
                Ok(true)
            }
            Some("created_agents") => {
                if let Some(b) = sc.read_bool_or_skip(1)? {
                    created_agents = b;
                }
                Ok(true)
            }
            _ => Ok(false),
        })
        .ok()?;
    scanner.finish().ok()?;

    if version != Some(1) {
        return None;
    }
    let key_file = key_file.filter(|s| !s.is_empty())?;
    Some(AgyMarker {
        key_file,
        created_plugins,
        created_agents,
    })
}

fn key_file_exists(key_file: &str) -> bool {
    fs::symlink_metadata(Path::new(key_file)).is_ok()
}

fn ensure_real_dir(path: &Path, err_msg: &str) -> Result<bool, String> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if meta.is_dir() && !is_reparse_or_symlink(&meta) {
                Ok(false)
            } else {
                Err(err_msg.to_owned())
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => match fs::create_dir(path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                if is_real_dir(path) {
                    Ok(false)
                } else {
                    Err(err_msg.to_owned())
                }
            }
            Err(_) => Err(err_msg.to_owned()),
        },
        Err(_) => Err(err_msg.to_owned()),
    }
}

fn write_plugin_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if !meta.is_file() || is_reparse_or_symlink(&meta) => {
            return Err("agy eklenti dosyası güvenli yazılamadı.".to_owned());
        }
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(_) => return Err("agy eklenti dosyası kontrol edilemedi.".to_owned()),
    }
    write_atomic(path, bytes).map_err(|_| "agy eklenti dosyası yazılamadı.".to_owned())
}

fn prepare_agy(cwd: &Path, room_bin: &Path, key_file: &Path) -> Result<RoomLaunch, String> {
    let room_bin_str = validate_path_str(room_bin, "Oda programı yolu")?;
    let key_file_str = validate_path_str(key_file, "Anahtar dosyası yolu")?;

    if !cwd.is_dir() {
        return Err("Çalışma klasörü bulunamadı.".to_owned());
    }

    let agents_dir = cwd.join(".agents");
    let plugins_dir = agents_dir.join("plugins");
    let plugin_dir = plugins_dir.join("miny-room");

    // Pre-check existing `.agents` / `plugins` / `miny-room` without following links.
    let mut inherit_created_agents = false;
    let mut inherit_created_plugins = false;

    match fs::symlink_metadata(&agents_dir) {
        Ok(m) if !m.is_dir() || is_reparse_or_symlink(&m) => {
            return Err(ERR_FOREIGN_PLUGIN.to_owned());
        }
        Ok(_) => match fs::symlink_metadata(&plugins_dir) {
            Ok(m) if !m.is_dir() || is_reparse_or_symlink(&m) => {
                return Err(ERR_FOREIGN_PLUGIN.to_owned());
            }
            Ok(_) => match fs::symlink_metadata(&plugin_dir) {
                Ok(m) => {
                    if !m.is_dir() || is_reparse_or_symlink(&m) {
                        return Err(ERR_FOREIGN_PLUGIN.to_owned());
                    }
                    let Some(marker) = read_marker(&plugin_dir) else {
                        return Err(ERR_FOREIGN_PLUGIN.to_owned());
                    };
                    if key_file_exists(&marker.key_file) {
                        return Err(ERR_OPEN_ROOM.to_owned());
                    }
                    // Leftover from a crashed session: remove only our files and inherit parent ownership.
                    inherit_created_agents = marker.created_agents;
                    inherit_created_plugins = marker.created_plugins;
                    remove_known_files(&plugin_dir);
                }
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(_) => return Err(ERR_FOREIGN_PLUGIN.to_owned()),
            },
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(_) => return Err(ERR_FOREIGN_PLUGIN.to_owned()),
        },
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(_) => return Err(ERR_FOREIGN_PLUGIN.to_owned()),
    }

    let created_agents =
        ensure_real_dir(&agents_dir, "agy eklenti klasörü oluşturulamadı.")? || inherit_created_agents;
    let created_plugins = match ensure_real_dir(&plugins_dir, "agy eklenti klasörü oluşturulamadı.")
    {
        Ok(created) => created || inherit_created_plugins,
        Err(err) => {
            if created_agents && is_real_dir(&agents_dir) {
                let _ = fs::remove_dir(&agents_dir);
            }
            return Err(err);
        }
    };
    if let Err(err) = ensure_real_dir(&plugin_dir, "agy eklenti klasörü oluşturulamadı.") {
        if created_plugins && is_real_dir(&plugins_dir) {
            let _ = fs::remove_dir(&plugins_dir);
        }
        if created_agents && is_real_dir(&agents_dir) {
            let _ = fs::remove_dir(&agents_dir);
        }
        return Err(err);
    }

    let marker_json = encode_marker(key_file_str, created_plugins, created_agents);
    let mcp_json = build_mcp_servers_json(room_bin_str, key_file_str);

    let files: [(&str, &[u8]); 4] = [
        (".gitignore", b"*\n"),
        (".miny", marker_json.as_bytes()),
        ("plugin.json", br#"{"name":"miny-room"}"#),
        ("mcp_config.json", mcp_json.as_bytes()),
    ];

    for (name, content) in files {
        if let Err(err) = write_plugin_file(&plugin_dir.join(name), content) {
            remove_known_files(&plugin_dir);
            let _ = fs::remove_dir(&plugin_dir);
            if created_plugins && is_real_dir(&plugins_dir) {
                let _ = fs::remove_dir(&plugins_dir);
            }
            if created_agents && is_real_dir(&agents_dir) {
                let _ = fs::remove_dir(&agents_dir);
            }
            return Err(err);
        }
    }

    Ok(RoomLaunch {
        args: Vec::new(),
        cleanup: Cleanup::AgyPlugin {
            cwd: cwd.to_path_buf(),
            key_file: key_file_str.to_owned(),
            created_plugins,
            created_agents,
        },
    })
}

fn remove_known_files(plugin_dir: &Path) {
    // Delete `.miny` last so a partial cleanup still identifies the folder as ours.
    for name in ["mcp_config.json", "plugin.json", ".gitignore", ".miny"] {
        let path = plugin_dir.join(name);
        if is_real_file(&path) {
            let _ = fs::remove_file(path);
        }
    }
}

fn cleanup_agy_plugin(
    cwd: &Path,
    expected_key: Option<&str>,
    created_plugins: bool,
    created_agents: bool,
) {
    let Some(plugin_dir) = existing_real_plugin_dir(cwd) else {
        return;
    };
    let Some(marker) = read_marker(&plugin_dir) else {
        return;
    };
    if let Some(expected) = expected_key
        && marker.key_file != expected
    {
        return;
    }

    remove_known_files(&plugin_dir);

    let agents_dir = cwd.join(".agents");
    let plugins_dir = agents_dir.join("plugins");
    let _ = fs::remove_dir(&plugin_dir);
    if created_plugins && is_real_dir(&plugins_dir) {
        let _ = fs::remove_dir(&plugins_dir);
    }
    if created_agents && is_real_dir(&agents_dir) {
        let _ = fs::remove_dir(&agents_dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::BTreeMap,
        env,
        ffi::{OsStr, OsString},
        fs,
        process::Command,
        sync::atomic::{AtomicU64, Ordering},
        time::{Duration, Instant, SystemTime, UNIX_EPOCH},
    };

    use crate::{
        CONPTY_TEST_LOCK, SessionManager, SessionState, TerminalConfig,
        prepare_claude_full_args_resume,
    };

    static DIR_SEQ: AtomicU64 = AtomicU64::new(0);

    struct GuardDir(PathBuf);

    impl GuardDir {
        fn new(tag: &str) -> Self {
            let seq = DIR_SEQ.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            let dir = env::temp_dir().join(format!(
                "miny-room-launch-{tag}-{}-{seq}-{nanos}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp test dir");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for GuardDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct EnvGuard {
        key: String,
        prev: Option<OsString>,
    }

    impl EnvGuard {
        fn set(key: &str, val: &OsStr) -> Self {
            let prev = env::var_os(key);
            unsafe {
                env::set_var(key, val);
            }
            Self {
                key: key.to_owned(),
                prev,
            }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            unsafe {
                if let Some(prev) = &self.prev {
                    env::set_var(&self.key, prev);
                } else {
                    env::remove_var(&self.key);
                }
            }
        }
    }

    /// Decode a TOML 1.0 basic string literal (`"..."`) back to its exact Rust `String`.
    fn decode_toml_basic_string(lit: &str) -> Result<String, String> {
        let inner = lit
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .ok_or_else(|| format!("not a quoted TOML basic string: {lit}"))?;
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch != '\\' {
                out.push(ch);
                continue;
            }
            let esc = chars.next().ok_or("dangling backslash")?;
            match esc {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'b' => out.push('\x08'),
                'f' => out.push('\x0c'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    if hex.len() != 4 {
                        return Err("short \\u escape".into());
                    }
                    let code = u32::from_str_radix(&hex, 16).map_err(|_| "bad \\u hex")?;
                    out.push(char::from_u32(code).ok_or("invalid scalar")?);
                }
                'U' => {
                    let hex: String = chars.by_ref().take(8).collect();
                    if hex.len() != 8 {
                        return Err("short \\U escape".into());
                    }
                    let code = u32::from_str_radix(&hex, 16).map_err(|_| "bad \\U hex")?;
                    out.push(char::from_u32(code).ok_or("invalid scalar")?);
                }
                other => return Err(format!("unknown escape \\{other}")),
            }
        }
        Ok(out)
    }

    fn snapshot_tree(root: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        let mut map = BTreeMap::new();
        fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
            let Ok(entries) = fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let rel = path.strip_prefix(base).unwrap_or(&path).to_path_buf();
                let meta = fs::symlink_metadata(&path).expect("metadata");
                if meta.is_dir() && !meta.file_type().is_symlink() {
                    out.insert(rel, None);
                    walk(base, &path, out);
                } else {
                    out.insert(rel, Some(fs::read(&path).unwrap_or_default()));
                }
            }
        }
        walk(root, root, &mut map);
        map
    }

    fn run_with_timeout(mut cmd: Command, timeout: Duration) -> (bool, String, String) {
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd.stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = cmd.spawn().expect("spawn test child");
        let deadline = Instant::now() + timeout;
        loop {
            match child.try_wait().expect("try_wait") {
                Some(_) => {
                    let output = child.wait_with_output().expect("wait_with_output");
                    return (
                        output.status.success(),
                        String::from_utf8_lossy(&output.stdout).into_owned(),
                        String::from_utf8_lossy(&output.stderr).into_owned(),
                    );
                }
                None if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("child command timed out after {timeout:?}");
                }
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    }

    #[test]
    fn claude_keeps_the_users_selected_servers() {
        let _guard = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = GuardDir::new("claude-selected");
        let cwd = root.path().join("proj");
        let tmp_dir = root.path().join("tmp");
        fs::create_dir_all(&cwd).unwrap();
        fs::create_dir_all(&tmp_dir).unwrap();

        let room_bin = root.path().join("miny-room.exe");
        let key_file = root.path().join("room-key.json");
        let claude_cfg = root.path().join("claude.json");
        let fake_claude = root.path().join("fake_claude.cmd");
        let fake_status = root.path().join("miny-status.exe");
        fs::write(&room_bin, b"fake").unwrap();
        fs::write(&key_file, b"{}").unwrap();
        fs::write(&fake_status, b"fake").unwrap();
        fs::write(&fake_claude, "@echo off\r\nping -n 15 127.0.0.1 >NUL\r\n").unwrap();
        fs::write(
            &claude_cfg,
            r#"{"mcpServers":{"fs":{"type":"stdio","command":"npx.cmd","args":["-y","fs-mcp"]}}}"#,
        )
        .unwrap();

        let _tmp_env = EnvGuard::set("MINY_SETTINGS_TMP_DIR", tmp_dir.as_os_str());
        let _mcp_env = EnvGuard::set("MINY_MCP_TMP_DIR", tmp_dir.as_os_str());
        let _status_env = EnvGuard::set("MINY_STATUS_BIN", fake_status.as_os_str());
        let _cfg_env = EnvGuard::set("MINY_CLAUDE_CONFIG_PATH", claude_cfg.as_os_str());
        let _claude_env = EnvGuard::set("MINY_CLAUDE_BIN", fake_claude.as_os_str());

        // 1. Direct RoomLaunch::prepare for Claude writes valid JSON and returns
        //    `--mcp-config <room_file> --allowedTools mcp__miny_room`.
        let launch =
            RoomLaunch::prepare(AgentKind::Claude, &cwd, &room_bin, &key_file, &tmp_dir).unwrap();
        let room_args = launch.args();
        assert_eq!(room_args.len(), 4, "unexpected room args: {room_args:?}");
        assert_eq!(room_args[0], "--mcp-config");
        let room_cfg_path = PathBuf::from(&room_args[1]);
        assert!(room_cfg_path.is_file(), "room mcp file must exist");
        assert!(
            room_cfg_path.starts_with(&tmp_dir),
            "room mcp file must live under temp_dir"
        );
        assert_eq!(room_args[2], "--allowedTools");
        assert_eq!(room_args[3], "mcp__miny_room");

        let room_cfg_text = fs::read_to_string(&room_cfg_path).unwrap();
        assert!(room_cfg_text.contains("\"mcpServers\""));
        assert!(room_cfg_text.contains("\"miny_room\""));
        assert!(room_cfg_text.contains("\"--key-file\""));

        // 2. Spawn in room, then restart with selected MCP ["fs"]: must contain TWO `--mcp-config`
        //    flags — the first identical to the existing selected-MCP flow (`--strict-mcp-config`),
        //    followed at the end by the room `--mcp-config` + `--allowedTools mcp__miny_room`.
        let mut mgr = SessionManager::default();
        let id = mgr
            .spawn_in_room(
                AgentKind::Claude,
                cwd.clone(),
                None,
                launch,
                TerminalConfig::default(),
            )
            .unwrap();
        mgr.restart_with_continue(id, TerminalConfig::default(), Some(vec!["fs".into()]))
            .unwrap();

        let session = mgr.session(id).unwrap();
        let args = session.command_args();
        let mcp_positions: Vec<usize> = args
            .iter()
            .enumerate()
            .filter_map(|(i, a)| (a == "--mcp-config").then_some(i))
            .collect();
        assert_eq!(
            mcp_positions.len(),
            2,
            "expected two --mcp-config flags, got: {args:?}"
        );
        // First `--mcp-config` is the session's selected-MCP temp file + `--strict-mcp-config`.
        let selected_mcp_file = session.temp_mcp_file().expect("selected mcp temp file");
        assert_eq!(PathBuf::from(&args[mcp_positions[0] + 1]), selected_mcp_file);
        assert_eq!(args[mcp_positions[0] + 2], "--strict-mcp-config");
        assert!(
            fs::read_to_string(selected_mcp_file)
                .unwrap()
                .contains("\"fs\""),
            "selected server 'fs' must remain in first --mcp-config"
        );
        // Second `--mcp-config` is the room config, followed by `--allowedTools mcp__miny_room`,
        // with no trailing positional arguments.
        assert_eq!(PathBuf::from(&args[mcp_positions[1] + 1]), room_cfg_path);
        assert_eq!(args[mcp_positions[1] + 2], "--allowedTools");
        assert_eq!(args[mcp_positions[1] + 3], "mcp__miny_room");
        assert_eq!(
            mcp_positions[1] + 4,
            args.len(),
            "nothing may follow --allowedTools: {args:?}"
        );

        // 3. When the user already supplied `--mcp-config`, both the user's `--mcp-config` and the
        //    room `--mcp-config` are present in order.
        let user_base = vec![
            "--mcp-config".to_owned(),
            r"C:\User\my-mcp.json".to_owned(),
        ];
        let mut combined = prepare_claude_full_args_resume(
            "s99",
            &cwd,
            &user_base,
            false,
            None,
            &["fs".into()],
            false,
        )
        .args;
        let launch2 =
            RoomLaunch::prepare(AgentKind::Claude, &cwd, &room_bin, &key_file, &tmp_dir).unwrap();
        combined.extend(launch2.args().iter().cloned());
        let user_pos = combined
            .iter()
            .position(|a| a == r"C:\User\my-mcp.json")
            .expect("user --mcp-config value preserved");
        let room_pos = combined
            .iter()
            .position(|a| a == &launch2.args()[1])
            .expect("room --mcp-config value appended");
        assert!(user_pos < room_pos);
        assert_eq!(combined[combined.len() - 2], "--allowedTools");
        assert_eq!(combined[combined.len() - 1], "mcp__miny_room");

        let room_cfg_2 = PathBuf::from(&launch2.args()[1]);
        drop(launch2);
        assert!(!room_cfg_2.exists(), "dropping RoomLaunch must delete room mcp file");

        mgr.terminate_all();
        assert!(
            !room_cfg_path.exists(),
            "terminating session must drop RoomLaunch and delete room mcp file"
        );
    }

    #[test]
    fn codex_arguments_survive_spaces_quotes_and_turkish_paths() {
        let root = GuardDir::new("codex-args");
        let cwd = root.path().join("proj");
        let tmp_dir = root.path().join("tmp");
        fs::create_dir_all(&cwd).unwrap();
        fs::create_dir_all(&tmp_dir).unwrap();

        let tricky_cases = [
            (
                r"C:\İş Dosyaları\a & b\%TEMP%\oda.exe",
                r"C:\İş Dosyaları\a & b\%TEMP%\1234-s1.json",
            ),
            (
                r#"C:\İş "özel" Dosyalar\a & b\%TEMP%\oda.exe"#,
                r#"C:\Kullanıcılar\Ömer'in "Odası"\a | b\%PATH%\key.json"#,
            ),
        ];

        for (bin_str, key_str) in tricky_cases {
            let launch = RoomLaunch::prepare(
                AgentKind::Codex,
                &cwd,
                Path::new(bin_str),
                Path::new(key_str),
                &tmp_dir,
            )
            .unwrap_or_else(|e| panic!("Codex prepare failed for {bin_str}: {e}"));

            let args = launch.args();
            assert_eq!(args.len(), 6, "unexpected codex args: {args:?}");
            assert_eq!(args[0], "-c");
            assert_eq!(args[2], "-c");
            assert_eq!(args[4], "-c");
            assert_eq!(args[5], "check_for_update_on_startup=false");

            // On Windows, pass the exact args through real `cmd /C` invoking a `.cmd` script
            // (both in a plain folder and a folder with spaces + Turkish chars), forwarding `%*`
            // to a child process just like npm's `codex.cmd`.
            #[cfg(windows)]
            {
                let ps_dump = root.path().join("dump_args.ps1");
                let out_file = root.path().join("received_args.txt");
                let ps_body = format!(
                    "[IO.File]::WriteAllLines('{}', $args, [Text.UTF8Encoding]::new($false))",
                    out_file.display().to_string().replace('\'', "''")
                );
                fs::write(&ps_dump, ps_body).unwrap();

                let spaced_dir = root.path().join("İş Dosyaları");
                fs::create_dir_all(&spaced_dir).unwrap();
                let plain_cmd = root.path().join("fake_codex.cmd");
                let spaced_cmd = spaced_dir.join("fake codex.cmd");
                let bat_body = format!(
                    "@echo off\r\npowershell.exe -NoProfile -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
                    ps_dump.display()
                );
                fs::write(&plain_cmd, &bat_body).unwrap();
                fs::write(&spaced_cmd, &bat_body).unwrap();

                for (use_call, cmd_script) in [(false, &plain_cmd), (true, &spaced_cmd)] {
                    let _ = fs::remove_file(&out_file);
                    let mut cmd = Command::new("cmd.exe");
                    cmd.arg("/C");
                    if use_call {
                        cmd.arg("call");
                    }
                    cmd.arg(cmd_script);
                    for a in args {
                        cmd.arg(a);
                    }
                    let (ok, stdout, stderr) = run_with_timeout(cmd, Duration::from_secs(10));
                    assert!(
                        ok,
                        "cmd /C failed (call={use_call}): stdout={stdout} stderr={stderr}"
                    );
                    let received: Vec<String> = fs::read_to_string(&out_file)
                        .expect("output file written")
                        .lines()
                        .map(str::to_owned)
                        .collect();
                    assert_eq!(
                        received, args,
                        "arguments corrupted through cmd /C (call={use_call})"
                    );

                    // Verify TOML decoding of the received arguments reproduces the exact paths.
                    let cmd_val = received[1]
                        .strip_prefix("mcp_servers.miny_room.command=")
                        .expect("command= prefix");
                    assert_eq!(decode_toml_basic_string(cmd_val).unwrap(), bin_str);

                    let args_val = received[3]
                        .strip_prefix("mcp_servers.miny_room.args=[")
                        .and_then(|s| s.strip_suffix(']'))
                        .expect("args=[...] format");
                    let (first_toml, second_toml) = args_val
                        .split_once(',')
                        .expect("two elements in args array");
                    assert_eq!(decode_toml_basic_string(first_toml).unwrap(), "--key-file");
                    assert_eq!(decode_toml_basic_string(second_toml).unwrap(), key_str);
                }

                // Also verify through real `SessionManager::spawn_in_room` (ConPTY + `command_invocation`
                // + `normalize_windows_cmd_args` + `alacritty_terminal` escaping).
                let _lock = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                let _codex_env = EnvGuard::set("MINY_CODEX_BIN", spaced_cmd.as_os_str());
                let _ = fs::remove_file(&out_file);
                let mut mgr = SessionManager::default();
                let id = mgr
                    .spawn_in_room(
                        AgentKind::Codex,
                        cwd.clone(),
                        None,
                        launch,
                        TerminalConfig::default(),
                    )
                    .unwrap();
                let deadline = Instant::now() + Duration::from_secs(10);
                while Instant::now() < deadline {
                    mgr.poll();
                    if out_file.is_file()
                        && matches!(
                            mgr.session(id).unwrap().info.state,
                            SessionState::Finished(_) | SessionState::Error(_)
                        )
                    {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                let received: Vec<String> = fs::read_to_string(&out_file)
                    .expect("ConPTY fake codex output written")
                    .lines()
                    .map(str::to_owned)
                    .collect();
                assert_eq!(received.len(), 6, "unexpected ConPTY received args: {received:?}");
                let cmd_val = received[1]
                    .strip_prefix("mcp_servers.miny_room.command=")
                    .expect("command= prefix");
                assert_eq!(decode_toml_basic_string(cmd_val).unwrap(), bin_str);
                let args_val = received[3]
                    .strip_prefix("mcp_servers.miny_room.args=[")
                    .and_then(|s| s.strip_suffix(']'))
                    .expect("args=[...] format");
                let (_, second_toml) = args_val.split_once(',').expect("args array");
                assert_eq!(decode_toml_basic_string(second_toml).unwrap(), key_str);
                mgr.terminate_all();
            }
        }

        // Unrepresentable / unsafe paths must return Err rather than launching a broken command.
        let bad_paths = [
            PathBuf::from(""),
            PathBuf::from("C:\\bad\nnewline\\oda.exe"),
            PathBuf::from("C:\\bad\rcarriage\\oda.exe"),
            PathBuf::from("C:\\bad\0nul\\oda.exe"),
            PathBuf::from(format!("C:\\{}\\oda.exe", "a".repeat(5000))),
        ];
        for bad in &bad_paths {
            assert!(
                RoomLaunch::prepare(AgentKind::Codex, &cwd, bad, Path::new(r"C:\k.json"), &tmp_dir)
                    .is_err(),
                "expected Err for unsafe room_bin: {bad:?}"
            );
            assert!(
                RoomLaunch::prepare(
                    AgentKind::Codex,
                    &cwd,
                    Path::new(r"C:\oda.exe"),
                    bad,
                    &tmp_dir
                )
                .is_err(),
                "expected Err for unsafe key_file: {bad:?}"
            );
        }

        // Non-UTF-8 OsString path must also return Err.
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            let invalid_utf16 = OsString::from_wide(&[b'C' as u16, b':' as u16, 0xD800]);
            assert!(
                RoomLaunch::prepare(
                    AgentKind::Codex,
                    &cwd,
                    Path::new(&invalid_utf16),
                    Path::new(r"C:\k.json"),
                    &tmp_dir
                )
                .is_err(),
                "expected Err for non-UTF-8 Windows path"
            );
        }
    }

    #[test]
    fn agy_plugin_is_written_ignored_by_git_and_removed() {
        let root = GuardDir::new("agy-git");
        let repo = root.path().join("repo");
        let tmp_dir = root.path().join("tmp");
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&tmp_dir).unwrap();

        let mut git_init = Command::new("git");
        git_init.args(["init", "-q"]).current_dir(&repo);
        let (ok, _, stderr) = run_with_timeout(git_init, Duration::from_secs(10));
        assert!(ok, "git init failed: {stderr}");

        let exclude_path = repo.join(".git").join("info").join("exclude");
        let exclude_before = fs::read(&exclude_path).ok();

        let room_bin = root.path().join("miny-room.exe");
        let key_file = root.path().join("1234-s1.json");
        fs::write(&room_bin, b"fake").unwrap();
        fs::write(&key_file, b"{}").unwrap();

        let launch =
            RoomLaunch::prepare(AgentKind::Agy, &repo, &room_bin, &key_file, &tmp_dir).unwrap();
        assert!(launch.args().is_empty(), "agy requires no CLI args");

        let plugin_dir = repo.join(".agents").join("plugins").join("miny-room");
        assert!(plugin_dir.is_dir());
        assert_eq!(
            fs::read_to_string(plugin_dir.join("plugin.json")).unwrap(),
            r#"{"name":"miny-room"}"#
        );
        let mcp_cfg = fs::read_to_string(plugin_dir.join("mcp_config.json")).unwrap();
        assert!(mcp_cfg.contains("\"mcpServers\""));
        assert!(mcp_cfg.contains("\"miny_room\""));
        assert!(mcp_cfg.contains("\"--key-file\""));
        assert_eq!(
            fs::read_to_string(plugin_dir.join(".gitignore"))
                .unwrap()
                .trim(),
            "*"
        );
        assert!(plugin_dir.join(".miny").is_file());

        // `.git/info/exclude` must NOT be modified.
        assert_eq!(fs::read(&exclude_path).ok(), exclude_before);

        // `git status --porcelain` must stay completely empty.
        let mut git_status = Command::new("git");
        git_status.args(["status", "--porcelain"]).current_dir(&repo);
        let (ok, stdout, stderr) = run_with_timeout(git_status, Duration::from_secs(10));
        assert!(ok, "git status failed: {stderr}");
        assert!(
            stdout.trim().is_empty(),
            "git status must ignore miny-room plugin, got: {stdout:?}"
        );

        // Dropping `RoomLaunch` restores the repo to its original state.
        drop(launch);
        assert!(!plugin_dir.exists());
        assert!(!repo.join(".agents").join("plugins").exists());
        assert!(!repo.join(".agents").exists());
        assert_eq!(fs::read(&exclude_path).ok(), exclude_before);
    }

    #[test]
    fn a_foreign_plugin_folder_is_left_alone() {
        let root = GuardDir::new("agy-foreign");
        let cwd = root.path().join("proj");
        let tmp_dir = root.path().join("tmp");
        let plugin_dir = cwd.join(".agents").join("plugins").join("miny-room");
        fs::create_dir_all(&plugin_dir).unwrap();
        fs::create_dir_all(&tmp_dir).unwrap();

        let foreign_file = plugin_dir.join("plugin.json");
        let foreign_bytes = br#"{"name":"custom-user-plugin"}"#;
        fs::write(&foreign_file, foreign_bytes).unwrap();

        let room_bin = root.path().join("miny-room.exe");
        let key_file = root.path().join("key.json");
        fs::write(&room_bin, b"fake").unwrap();
        fs::write(&key_file, b"{}").unwrap();

        let err = RoomLaunch::prepare(AgentKind::Agy, &cwd, &room_bin, &key_file, &tmp_dir)
            .err()
            .expect("foreign plugin folder must be refused");
        assert_eq!(err, "Bu klasörde miny-room adlı başka bir eklenti var.");
        assert_eq!(fs::read(&foreign_file).unwrap(), foreign_bytes);
        assert!(!plugin_dir.join(".miny").exists());

        // `remove_leftover` must also leave foreign folders untouched.
        remove_leftover(&cwd);
        assert_eq!(fs::read(&foreign_file).unwrap(), foreign_bytes);
    }

    #[test]
    fn a_folder_used_by_another_open_room_is_refused() {
        let root = GuardDir::new("agy-open-room");
        let cwd = root.path().join("proj");
        let tmp_dir = root.path().join("tmp");
        fs::create_dir_all(&cwd).unwrap();
        fs::create_dir_all(&tmp_dir).unwrap();

        let room_bin = root.path().join("miny-room.exe");
        let key1 = root.path().join("key1.json");
        let key2 = root.path().join("key2.json");
        fs::write(&room_bin, b"fake").unwrap();
        fs::write(&key1, b"{\"v\":1}").unwrap();
        fs::write(&key2, b"{\"v\":1}").unwrap();

        let first =
            RoomLaunch::prepare(AgentKind::Agy, &cwd, &room_bin, &key1, &tmp_dir).unwrap();
        let mcp_before =
            fs::read_to_string(cwd.join(".agents/plugins/miny-room/mcp_config.json")).unwrap();

        let err = RoomLaunch::prepare(AgentKind::Agy, &cwd, &room_bin, &key2, &tmp_dir)
            .err()
            .expect("second open room in same folder must be refused");
        assert_eq!(err, "Bu klasörü başka bir açık oda kullanıyor.");

        // First room's plugin must remain untouched.
        assert_eq!(
            fs::read_to_string(cwd.join(".agents/plugins/miny-room/mcp_config.json")).unwrap(),
            mcp_before
        );

        // `remove_leftover` must NOT remove a live room's plugin either.
        remove_leftover(&cwd);
        assert!(cwd.join(".agents/plugins/miny-room/.miny").is_file());

        drop(first);
        assert!(!cwd.join(".agents").exists());
    }

    #[test]
    fn a_leftover_of_a_crash_is_removed() {
        let root = GuardDir::new("agy-crash");
        let cwd = root.path().join("proj");
        let tmp_dir = root.path().join("tmp");
        fs::create_dir_all(&cwd).unwrap();
        fs::create_dir_all(&tmp_dir).unwrap();

        let room_bin = root.path().join("miny-room.exe");
        let dead_key = root.path().join("dead-key.json");
        let fresh_key = root.path().join("fresh-key.json");
        fs::write(&room_bin, b"fake").unwrap();
        fs::write(&dead_key, b"{}").unwrap();
        fs::write(&fresh_key, b"{}").unwrap();

        // Simulate a crash by forgetting `RoomLaunch` without running Drop, then deleting the key.
        let crashed =
            RoomLaunch::prepare(AgentKind::Agy, &cwd, &room_bin, &dead_key, &tmp_dir).unwrap();
        std::mem::forget(crashed);
        fs::remove_file(&dead_key).unwrap();

        assert!(cwd.join(".agents/plugins/miny-room/.miny").is_file());

        // 1. `remove_leftover` removes the crashed plugin and empty directories we created.
        remove_leftover(&cwd);
        assert!(!cwd.join(".agents/plugins/miny-room").exists());
        assert!(!cwd.join(".agents").exists());

        // An agy started outside a room does the same.
        std::mem::forget(RoomLaunch::prepare(AgentKind::Agy, &cwd, &room_bin, &dead_key, &tmp_dir).unwrap());
        #[cfg(windows)]
        {
            let _guard = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
            let fake_agy = root.path().join("fake_agy.cmd");
            fs::write(&fake_agy, "@echo off\r\n").unwrap();
            let _agy_env = EnvGuard::set("MINY_AGY_BIN", fake_agy.as_os_str());
            let mut mgr = SessionManager::default();
            mgr.spawn_with_config(AgentKind::Agy, cwd.clone(), None, TerminalConfig::default()).unwrap();
            assert!(!cwd.join(".agents").exists());
            mgr.terminate_all();
        }

        // 2. If a crash leftover is still on disk when a new room calls `prepare`, `prepare`
        //    succeeds by replacing the dead leftover.
        let crashed2 =
            RoomLaunch::prepare(AgentKind::Agy, &cwd, &room_bin, &dead_key, &tmp_dir).unwrap();
        std::mem::forget(crashed2);
        let recovered =
            RoomLaunch::prepare(AgentKind::Agy, &cwd, &room_bin, &fresh_key, &tmp_dir).unwrap();
        let mcp = fs::read_to_string(cwd.join(".agents/plugins/miny-room/mcp_config.json"))
            .unwrap();
        assert!(mcp.contains("fresh-key.json"));
        drop(recovered);
        assert!(!cwd.join(".agents").exists());
    }

    #[test]
    fn user_level_settings_are_never_written() {
        let _guard = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = GuardDir::new("no-user-settings");
        let fake_home = root.path().join("home");
        let fake_appdata = fake_home.join("AppData").join("Roaming");
        let fake_local = fake_home.join("AppData").join("Local");
        let cwd = root.path().join("proj");
        let tmp_dir = root.path().join("miny-tmp");

        fs::create_dir_all(fake_home.join(".claude")).unwrap();
        fs::create_dir_all(fake_home.join(".codex")).unwrap();
        fs::create_dir_all(fake_home.join(".gemini").join("antigravity-cli")).unwrap();
        fs::create_dir_all(&fake_appdata).unwrap();
        fs::create_dir_all(&fake_local).unwrap();
        fs::create_dir_all(&cwd).unwrap();
        fs::create_dir_all(&tmp_dir).unwrap();

        fs::write(fake_home.join(".claude.json"), b"{\"mcpServers\":{}}").unwrap();
        fs::write(fake_home.join(".claude/settings.json"), b"{\"model\":\"x\"}").unwrap();
        fs::write(fake_home.join(".codex/config.toml"), b"model = \"o3\"\n").unwrap();
        fs::write(
            fake_home.join(".gemini/antigravity-cli/settings.json"),
            b"{\"trustedWorkspaces\":[]}",
        )
        .unwrap();

        let before = snapshot_tree(&fake_home);

        let _e1 = EnvGuard::set("USERPROFILE", fake_home.as_os_str());
        let _e2 = EnvGuard::set("HOME", fake_home.as_os_str());
        let _e3 = EnvGuard::set("APPDATA", fake_appdata.as_os_str());
        let _e4 = EnvGuard::set("LOCALAPPDATA", fake_local.as_os_str());
        let _e5 = EnvGuard::set("MINY_SETTINGS_TMP_DIR", tmp_dir.as_os_str());
        let _e6 = EnvGuard::set("MINY_MCP_TMP_DIR", tmp_dir.as_os_str());

        let room_bin = root.path().join("miny-room.exe");
        let key_file = root.path().join("key.json");
        let fake_agent = root.path().join("fake_agent.cmd");
        let fake_status = root.path().join("miny-status.exe");
        fs::write(&room_bin, b"fake").unwrap();
        fs::write(&key_file, b"{}").unwrap();
        fs::write(&fake_status, b"fake").unwrap();
        fs::write(&fake_agent, "@echo off\r\nexit /b 0\r\n").unwrap();

        let _e7 = EnvGuard::set("MINY_STATUS_BIN", fake_status.as_os_str());
        let _e8 = EnvGuard::set("MINY_CLAUDE_BIN", fake_agent.as_os_str());
        let _e9 = EnvGuard::set("MINY_CODEX_BIN", fake_agent.as_os_str());
        let _e10 = EnvGuard::set("MINY_AGY_BIN", fake_agent.as_os_str());

        let mut mgr = SessionManager::default();
        for agent in [AgentKind::Claude, AgentKind::Codex, AgentKind::Agy] {
            let launch =
                RoomLaunch::prepare(agent, &cwd, &room_bin, &key_file, &tmp_dir).unwrap();
            mgr.spawn_in_room(agent, cwd.clone(), None, launch, TerminalConfig::default())
                .unwrap();
        }
        mgr.terminate_all();

        let after = snapshot_tree(&fake_home);
        assert_eq!(
            after, before,
            "user-level home/settings directories must not be written"
        );
    }

    #[test]
    fn a_restarted_session_keeps_its_room_once() {
        let _guard = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = GuardDir::new("restart-room");
        let cwd = root.path().join("proj");
        let tmp_dir = root.path().join("tmp");
        fs::create_dir_all(&cwd).unwrap();
        fs::create_dir_all(&tmp_dir).unwrap();

        let room_bin = root.path().join("miny-room.exe");
        let key_claude = root.path().join("key-claude.json");
        let key_codex = root.path().join("key-codex.json");
        let key_agy = root.path().join("key-agy.json");
        let fake_exit = root.path().join("fake_exit.cmd");
        let fake_status = root.path().join("miny-status.exe");
        fs::write(&room_bin, b"fake").unwrap();
        fs::write(&key_claude, b"{}").unwrap();
        fs::write(&key_codex, b"{}").unwrap();
        fs::write(&key_agy, b"{}").unwrap();
        fs::write(&fake_status, b"fake").unwrap();
        fs::write(&fake_exit, "@echo off\r\nexit /b 0\r\n").unwrap();

        let _e1 = EnvGuard::set("MINY_SETTINGS_TMP_DIR", tmp_dir.as_os_str());
        let _e2 = EnvGuard::set("MINY_MCP_TMP_DIR", tmp_dir.as_os_str());
        let _e3 = EnvGuard::set("MINY_STATUS_BIN", fake_status.as_os_str());
        let _e4 = EnvGuard::set("MINY_CLAUDE_BIN", fake_exit.as_os_str());
        let _e5 = EnvGuard::set("MINY_CODEX_BIN", fake_exit.as_os_str());
        let _e6 = EnvGuard::set("MINY_AGY_BIN", fake_exit.as_os_str());

        let claude_launch =
            RoomLaunch::prepare(AgentKind::Claude, &cwd, &room_bin, &key_claude, &tmp_dir)
                .unwrap();
        let claude_room_file = PathBuf::from(&claude_launch.args()[1]);
        let codex_launch =
            RoomLaunch::prepare(AgentKind::Codex, &cwd, &room_bin, &key_codex, &tmp_dir).unwrap();
        let agy_launch =
            RoomLaunch::prepare(AgentKind::Agy, &cwd, &room_bin, &key_agy, &tmp_dir).unwrap();

        let mut mgr = SessionManager::default();
        let s_claude = mgr
            .spawn_in_room(
                AgentKind::Claude,
                cwd.clone(),
                None,
                claude_launch,
                TerminalConfig::default(),
            )
            .unwrap();
        let s_codex = mgr
            .spawn_in_room(
                AgentKind::Codex,
                cwd.clone(),
                None,
                codex_launch,
                TerminalConfig::default(),
            )
            .unwrap();
        let s_agy = mgr
            .spawn_in_room(
                AgentKind::Agy,
                cwd.clone(),
                None,
                agy_launch,
                TerminalConfig::default(),
            )
            .unwrap();

        let wait_exited = |mgr: &mut SessionManager, id| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                mgr.poll();
                if matches!(
                    mgr.session(id).unwrap().info.state,
                    SessionState::Finished(_) | SessionState::Error(_)
                ) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            panic!("session {id:?} did not exit within timeout");
        };

        // 1. Wait for exit, then restart via `restart()` twice.
        for _ in 0..2 {
            wait_exited(&mut mgr, s_claude);
            assert!(
                claude_room_file.is_file(),
                "room mcp file must survive until session removal so restart still works"
            );
            mgr.restart(s_claude).unwrap();
            let c_args = mgr.session(s_claude).unwrap().command_args();
            assert_eq!(
                c_args.iter().filter(|a| *a == "mcp__miny_room").count(),
                1,
                "Claude room args must appear once after restart: {c_args:?}"
            );
            assert_eq!(
                c_args
                    .iter()
                    .filter(|a| Path::new(a.as_str()) == claude_room_file)
                    .count(),
                1,
                "Claude room mcp path must appear once after restart: {c_args:?}"
            );

            wait_exited(&mut mgr, s_codex);
            mgr.restart(s_codex).unwrap();
            let x_args = mgr.session(s_codex).unwrap().command_args();
            assert_eq!(
                x_args
                    .iter()
                    .filter(|a| a.starts_with("mcp_servers.miny_room.command="))
                    .count(),
                1,
                "Codex room command must appear once after restart: {x_args:?}"
            );
            assert_eq!(
                x_args
                    .iter()
                    .filter(|a| *a == "check_for_update_on_startup=false")
                    .count(),
                1,
                "Codex update flag must appear once after restart: {x_args:?}"
            );

            wait_exited(&mut mgr, s_agy);
            mgr.restart(s_agy).unwrap();
            assert!(cwd.join(".agents/plugins/miny-room/.miny").is_file());
        }

        // 2. Also test `restart_with_continue` twice for each agent.
        for _ in 0..2 {
            mgr.restart_with_continue(s_claude, TerminalConfig::default(), None)
                .unwrap();
            let c_args = mgr.session(s_claude).unwrap().command_args();
            assert_eq!(
                c_args.iter().filter(|a| *a == "mcp__miny_room").count(),
                1,
                "Claude room args duplicated on restart_with_continue: {c_args:?}"
            );
            assert_eq!(c_args[c_args.len() - 2], "--allowedTools");
            assert_eq!(c_args[c_args.len() - 1], "mcp__miny_room");

            mgr.restart_with_continue(s_codex, TerminalConfig::default(), None)
                .unwrap();
            let x_args = mgr.session(s_codex).unwrap().command_args();
            assert_eq!(
                x_args
                    .iter()
                    .filter(|a| a.starts_with("mcp_servers.miny_room.command="))
                    .count(),
                1,
                "Codex room args duplicated on restart_with_continue: {x_args:?}"
            );
            assert_eq!(
                x_args
                    .iter()
                    .filter(|a| a.starts_with("mcp_servers.miny_room.args="))
                    .count(),
                1,
                "Codex room args array duplicated on restart_with_continue: {x_args:?}"
            );

            mgr.restart_with_continue(s_agy, TerminalConfig::default(), None)
                .unwrap();
            assert!(cwd.join(".agents/plugins/miny-room/.miny").is_file());
        }

        // 3. Removing sessions drops their RoomLaunch and deletes written files.
        assert!(mgr.remove(s_claude));
        assert!(!claude_room_file.exists());
        assert!(mgr.remove(s_agy));
        assert!(!cwd.join(".agents").exists());
        mgr.terminate_all();
    }

    #[test]
    fn shell_is_refused_and_resolve_room_bin_respects_override() {
        let _guard = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = GuardDir::new("shell-and-resolve");
        let tmp = root.path().join("tmp");
        fs::create_dir_all(&tmp).unwrap();
        let fake_bin = root.path().join("miny-room.exe");
        let key_file = root.path().join("key.json");
        fs::write(&fake_bin, b"fake").unwrap();
        fs::write(&key_file, b"{}").unwrap();

        assert!(
            RoomLaunch::prepare(AgentKind::Shell, root.path(), &fake_bin, &key_file, &tmp).is_err()
        );

        {
            let _env = EnvGuard::set("MINY_ROOM_BIN", fake_bin.as_os_str());
            assert_eq!(resolve_room_bin(), Some(fake_bin.clone()));
        }
        {
            let missing = root.path().join("missing-miny-room.exe");
            let _env = EnvGuard::set("MINY_ROOM_BIN", missing.as_os_str());
            assert_eq!(resolve_room_bin(), None);
        }
    }

    #[test]
    fn agy_preserves_existing_parent_dirs_and_never_follows_junctions() {
        let root = GuardDir::new("agy-safety");
        let cwd = root.path().join("proj");
        let tmp_dir = root.path().join("tmp");
        fs::create_dir_all(cwd.join(".agents").join("plugins")).unwrap();
        fs::create_dir_all(&tmp_dir).unwrap();
        let other_plugin = cwd.join(".agents").join("plugins").join("other-plugin");
        fs::create_dir_all(&other_plugin).unwrap();

        let room_bin = root.path().join("miny-room.exe");
        let key_file = root.path().join("key.json");
        fs::write(&room_bin, b"fake").unwrap();
        fs::write(&key_file, b"{}").unwrap();

        // Pre-existing `.agents/plugins` must NOT be removed even if `other-plugin` is removed
        // later, because Miny did not create `.agents` or `plugins`.
        let launch =
            RoomLaunch::prepare(AgentKind::Agy, &cwd, &room_bin, &key_file, &tmp_dir).unwrap();
        fs::remove_dir(&other_plugin).unwrap();
        drop(launch);
        assert!(!cwd.join(".agents/plugins/miny-room").exists());
        assert!(cwd.join(".agents/plugins").is_dir());
        assert!(cwd.join(".agents").is_dir());

        // If an extra non-Miny file appears inside `miny-room`, drop removes ONLY our 4 files
        // and leaves the extra file and non-empty directory intact.
        let launch_extra =
            RoomLaunch::prepare(AgentKind::Agy, &cwd, &room_bin, &key_file, &tmp_dir).unwrap();
        let extra_file = cwd.join(".agents/plugins/miny-room/user_note.txt");
        fs::write(&extra_file, b"do-not-delete").unwrap();
        drop(launch_extra);
        assert!(extra_file.is_file(), "non-Miny file must not be deleted");
        assert!(!cwd.join(".agents/plugins/miny-room/.miny").exists());
        assert!(!cwd.join(".agents/plugins/miny-room/plugin.json").exists());
        assert!(!cwd.join(".agents/plugins/miny-room/mcp_config.json").exists());
        assert!(!cwd.join(".agents/plugins/miny-room/.gitignore").exists());
        fs::remove_file(&extra_file).unwrap();
        fs::remove_dir(cwd.join(".agents/plugins/miny-room")).unwrap();

        // Junction test on Windows: if `.agents/plugins/miny-room` is a directory junction to
        // a victim folder outside `cwd`, `prepare` refuses it and `remove_leftover` never
        // deletes files inside the victim folder.
        #[cfg(windows)]
        {
            let victim = root.path().join("victim");
            fs::create_dir_all(&victim).unwrap();
            let victim_file = victim.join("precious.txt");
            fs::write(&victim_file, b"keep-me").unwrap();
            let victim_marker = victim.join(".miny");
            fs::write(
                &victim_marker,
                r#"{"v":1,"key_file":"C:\\nonexistent\\dead.json","created_plugins":false,"created_agents":false}"#,
            )
            .unwrap();

            let link = cwd.join(".agents").join("plugins").join("miny-room");
            let mut mklink = Command::new("cmd.exe");
            mklink.args([
                "/C",
                "mklink",
                "/J",
                &link.to_string_lossy(),
                &victim.to_string_lossy(),
            ]);
            let (ok, _, stderr) = run_with_timeout(mklink, Duration::from_secs(5));
            assert!(ok, "mklink /J failed: {stderr}");

            assert!(
                RoomLaunch::prepare(AgentKind::Agy, &cwd, &room_bin, &key_file, &tmp_dir).is_err()
            );
            remove_leftover(&cwd);
            assert!(victim_file.is_file(), "junction target file must never be touched");
            assert!(victim_marker.is_file(), "junction target marker must never be deleted");

            // Clean up the junction itself (removes only the junction, not victim).
            let _ = fs::remove_dir(&link);
        }
    }

    #[test]
    fn spawn_in_room_resumes_only_claude_with_valid_id_and_claude_temp_is_sweepable() {
        let _guard = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let root = GuardDir::new("resume-and-sweep");
        let cwd = root.path().join("proj");
        let tmp_dir = root.path().join("tmp");
        fs::create_dir_all(&cwd).unwrap();
        fs::create_dir_all(&tmp_dir).unwrap();

        let room_bin = root.path().join("miny-room.exe");
        let key_file = root.path().join("key.json");
        let fake_agent = root.path().join("fake_agent.cmd");
        let fake_status = root.path().join("miny-status.exe");
        fs::write(&room_bin, b"fake").unwrap();
        fs::write(&key_file, b"{}").unwrap();
        fs::write(&fake_status, b"fake").unwrap();
        fs::write(&fake_agent, "@echo off\r\nping -n 10 127.0.0.1 >NUL\r\n").unwrap();

        let _e1 = EnvGuard::set("MINY_SETTINGS_TMP_DIR", tmp_dir.as_os_str());
        let _e2 = EnvGuard::set("MINY_MCP_TMP_DIR", tmp_dir.as_os_str());
        let _e3 = EnvGuard::set("MINY_STATUS_BIN", fake_status.as_os_str());
        let _e4 = EnvGuard::set("MINY_CLAUDE_BIN", fake_agent.as_os_str());
        let _e5 = EnvGuard::set("MINY_CODEX_BIN", fake_agent.as_os_str());
        let _e6 = EnvGuard::set("MINY_AGY_BIN", fake_agent.as_os_str());

        let valid_id = "0f8fad5b-d9cb-469f-a165-70867728950e".to_owned();
        let mut mgr = SessionManager::default();

        // 1. Claude with valid resume_id -> uses `--resume <id>`, NOT `--continue`.
        let l1 =
            RoomLaunch::prepare(AgentKind::Claude, &cwd, &room_bin, &key_file, &tmp_dir).unwrap();
        let c1_file = PathBuf::from(&l1.args()[1]);
        let name = c1_file.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("claude-mcp-") && name.contains("-pid") && name.ends_with(".json"),
            "Claude room temp file must match stale MCP sweeper pattern: {name}"
        );
        let id1 = mgr
            .spawn_in_room(
                AgentKind::Claude,
                cwd.clone(),
                Some(valid_id.clone()),
                l1,
                TerminalConfig::default(),
            )
            .unwrap();
        let a1 = mgr.session(id1).unwrap().command_args();
        let rpos = a1.iter().position(|a| a == "--resume").expect("--resume");
        assert_eq!(a1[rpos + 1], valid_id);
        assert!(!a1.iter().any(|a| a == "--continue"));

        // 2. Claude with None -> fresh conversation (neither `--resume` nor `--continue`).
        let l2 =
            RoomLaunch::prepare(AgentKind::Claude, &cwd, &room_bin, &key_file, &tmp_dir).unwrap();
        let id2 = mgr
            .spawn_in_room(
                AgentKind::Claude,
                cwd.clone(),
                None,
                l2,
                TerminalConfig::default(),
            )
            .unwrap();
        let a2 = mgr.session(id2).unwrap().command_args();
        assert!(!a2.iter().any(|a| a == "--resume" || a == "--continue"));

        // 3. Codex and agy ignore `resume_id` and start fresh conversations.
        let l3 =
            RoomLaunch::prepare(AgentKind::Codex, &cwd, &room_bin, &key_file, &tmp_dir).unwrap();
        let id3 = mgr
            .spawn_in_room(
                AgentKind::Codex,
                cwd.clone(),
                Some(valid_id.clone()),
                l3,
                TerminalConfig::default(),
            )
            .unwrap();
        let a3 = mgr.session(id3).unwrap().command_args();
        assert!(!a3.iter().any(|a| a == "resume" || a == "--last"));

        let l4 =
            RoomLaunch::prepare(AgentKind::Agy, &cwd, &room_bin, &key_file, &tmp_dir).unwrap();
        let id4 = mgr
            .spawn_in_room(
                AgentKind::Agy,
                cwd.clone(),
                Some(valid_id),
                l4,
                TerminalConfig::default(),
            )
            .unwrap();
        let a4 = mgr.session(id4).unwrap().command_args();
        assert!(!a4.iter().any(|a| a == "--continue" || a == "--resume"));

        // 4. Verify stale sweeper recognizes a crashed Claude room MCP file (dead PID).
        let dead_room_file = tmp_dir.join("claude-mcp-room-pid99999991-0.json");
        fs::write(&dead_room_file, b"{}").unwrap();
        let swept = ade_state::cleanup_stale_mcp_configs_with(&tmp_dir, |pid| {
            pid == std::process::id()
        });
        assert!(swept >= 1);
        assert!(!dead_room_file.exists());
        assert!(c1_file.is_file(), "live session's room file must stay");

        mgr.terminate_all();
    }
}
