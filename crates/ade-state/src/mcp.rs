//! Privacy-first Claude MCP server list reader and per-session temporary `--mcp-config` writer.
//!
//! Security & privacy invariants:
//! - Listing MCP servers (`scan_claude_mcp_servers*` / `read_claude_mcp_servers`) uses the
//!   streaming `JsonScanner` and extracts ONLY server name, transport type, and command basename.
//!   `env`, `headers`, `args`, `url`, `oauthAccount`, `history`, and every other field are
//!   skipped in-place WITHOUT allocating a `String`.
//! - `~/.claude.json` is strictly READ-ONLY; Miny never writes to `~/.claude*`.
//! - When a user explicitly selects servers for a single Claude session, Miny extracts ONLY
//!   the selected server definitions into a per-session temporary file under
//!   `%LOCALAPPDATA%\Miny\tmp\claude-mcp-*.json` so Claude can launch them with
//!   `--mcp-config <tmp> --strict-mcp-config`. That file is deleted on session exit/removal/restart
//!   and swept on every Miny startup, is NEVER logged, NEVER persisted in `state.json`, and NEVER
//!   echoed in error messages.

use std::{
    collections::{BTreeMap, HashSet},
    env, fmt, fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::json::{JsonScanner, ScanStats, quote_string};

/// Maximum permitted size for reading `~/.claude.json` (16 MiB safety cap).
pub const MAX_CLAUDE_CONFIG_BYTES: usize = 16 * 1024 * 1024;

/// Maximum age after which a leftover `claude-mcp-*.json` temp file is unconditionally swept
/// even if its embedded PID still appears alive (24 hours).
pub const DEFAULT_MCP_TEMP_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// Clock/filesystem rounding tolerance when comparing process start times with file timestamps.
const START_TIME_TOLERANCE: Duration = Duration::from_secs(2);

const MAX_SERVER_NAME_CHARS: usize = 96;
const MAX_BASENAME_CHARS: usize = 96;

static MCP_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpTransport {
    Stdio,
    Http,
    Sse,
    StreamableHttp,
    Unknown,
}

impl McpTransport {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
            Self::Sse => "sse",
            Self::StreamableHttp => "streamable-http",
            Self::Unknown => "bilinmeyen",
        }
    }

    fn from_str_lossy(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.eq_ignore_ascii_case("stdio") {
            Self::Stdio
        } else if trimmed.eq_ignore_ascii_case("http") {
            Self::Http
        } else if trimmed.eq_ignore_ascii_case("sse") {
            Self::Sse
        } else if trimmed.eq_ignore_ascii_case("streamable-http")
            || trimmed.eq_ignore_ascii_case("streamablehttp")
        {
            Self::StreamableHttp
        } else {
            Self::Unknown
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpScope {
    Global,
    Project,
}

/// Safe metadata-only summary of one configured Claude MCP server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerSummary {
    pub name: String,
    pub transport: McpTransport,
    pub command_basename: Option<String>,
    pub scope: McpScope,
}

/// Strictly allowlisted process-matching hint for verifying whether a selected MCP server has a
/// live descendant process in the session's ToolHelp32 tree.
///
/// Privacy invariant: NEVER logged, NEVER persisted, NEVER sent to UI. `first_arg_basename`
/// only captures an allowlisted executable/launcher basename (e.g. `npx`, `node`, `python`,
/// `uvx`, or a clean `.exe`/`.cmd` filename) and discards all flags, URLs, secrets, and paths.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpRuntimeHint {
    pub name: String,
    pub transport: McpTransport,
    pub command_basename: Option<String>,
    pub first_arg_basename: Option<String>,
}

impl McpServerSummary {
    /// Human-readable Turkish subtitle for the MCP selection panel (never contains secrets/paths).
    pub fn detail_label(&self) -> String {
        let mut parts = Vec::with_capacity(3);
        parts.push(self.transport.label());
        if let Some(cmd) = &self.command_basename {
            parts.push(cmd.as_str());
        }
        if self.scope == McpScope::Project {
            parts.push("proje");
        }
        parts.join(" · ")
    }
}

/// Static, content-free error type for MCP config scanning and temp config writing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpError {
    FileTooLarge,
    ReadFailed,
    InvalidJson,
    WriteFailed,
}

impl fmt::Display for McpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FileTooLarge => write!(f, "Claude yapılandırma dosyası boyut sınırını aşıyor"),
            Self::ReadFailed => write!(f, "Claude yapılandırma dosyası okunamadı"),
            Self::InvalidJson => write!(f, "Claude yapılandırma dosyası geçerli JSON değil"),
            Self::WriteFailed => write!(f, "Geçici MCP yapılandırma dosyası yazılamadı"),
        }
    }
}

impl std::error::Error for McpError {}

/// Outcome of preparing per-session `--mcp-config <tmp> --strict-mcp-config` Claude CLI args.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaudeMcpLaunch {
    /// Temporary per-session MCP config written under `%LOCALAPPDATA%\Miny\tmp` and appended.
    Applied {
        args: Vec<String>,
        temp_file: PathBuf,
        applied_count: usize,
        missing_names: Vec<String>,
    },
    /// Caller/user already passed `--mcp-config` or `--strict-mcp-config`; preserve untouched.
    UserMcpConfigPreserved { args: Vec<String>, reason: String },
    /// Could not create/write temp MCP config; preserve existing args without crashing.
    WriteFailed { args: Vec<String>, reason: String },
}

/// Default path to Claude Code's user configuration (`~/.claude.json`), with test override.
pub fn default_claude_config_path() -> Option<PathBuf> {
    if let Some(override_path) = env::var_os("MINY_CLAUDE_CONFIG_PATH")
        && !override_path.is_empty()
    {
        return Some(PathBuf::from(override_path));
    }
    #[cfg(windows)]
    if let Some(profile) = env::var_os("USERPROFILE")
        && !profile.is_empty()
    {
        return Some(PathBuf::from(profile).join(".claude.json"));
    }
    if let Some(home) = env::var_os("HOME")
        && !home.is_empty()
    {
        return Some(PathBuf::from(home).join(".claude.json"));
    }
    None
}

/// Default directory for Miny's temporary per-session MCP config files (`%LOCALAPPDATA%\Miny\tmp`).
pub fn default_mcp_temp_dir() -> PathBuf {
    if let Some(dir) = env::var_os("MINY_MCP_TMP_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    if let Some(dir) = env::var_os("MINY_SETTINGS_TMP_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    #[cfg(windows)]
    if let Some(local) = env::var_os("LOCALAPPDATA")
        && !local.is_empty()
    {
        return PathBuf::from(local).join("Miny").join("tmp");
    }
    if let Some(xdg) = env::var_os("XDG_STATE_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("Miny").join("tmp");
    }
    if let Some(home) = env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("Miny")
            .join("tmp");
    }
    env::temp_dir().join("Miny").join("tmp")
}

/// Normalize a path string into a stack-friendly comparable form (forward slashes, no trailing
/// slash, ASCII lowercase on Windows).
fn normalize_path_key(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    while s.len() > 1 && s.ends_with('/') {
        // Keep drive roots like "C:/" normalized to "c:"
        s.pop();
    }
    if cfg!(windows) {
        s.make_ascii_lowercase();
    }
    s
}

fn paths_match_normalized(key_raw: &str, target_norm: &str) -> bool {
    let trimmed = key_raw.trim();
    let mut end = trimmed.len();
    while end > 1 && matches!(trimmed.as_bytes()[end - 1], b'/' | b'\\') {
        end -= 1;
    }
    let slice = &trimmed[..end];
    if slice.len() != target_norm.len() {
        return false;
    }
    slice.bytes().zip(target_norm.bytes()).all(|(a, b)| {
        let na = if a == b'\\' { b'/' } else { a };
        if cfg!(windows) {
            na.to_ascii_lowercase() == b
        } else {
            na == b
        }
    })
}

fn sanitize_server_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let clean: String = trimmed
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_SERVER_NAME_CHARS)
        .collect();
    (!clean.is_empty()).then_some(clean)
}

fn scan_mcp_servers_map(
    scanner: &mut JsonScanner<'_>,
    depth: usize,
    scope: McpScope,
    out: &mut BTreeMap<String, McpServerSummary>,
) -> Result<bool, crate::json::JsonError> {
    scanner.skip_ws();
    if scanner.peek() != Some(b'{') {
        return Ok(false);
    }
    scanner.scan_object_keyed::<128, _>(depth, |server_key, sc| {
        let Some(key_raw) = server_key.as_str() else {
            return Ok(false);
        };
        let Some(name) = sanitize_server_name(key_raw) else {
            return Ok(false);
        };
        sc.skip_ws();
        if sc.peek() != Some(b'{') {
            return Ok(false);
        }
        let mut transport: Option<McpTransport> = None;
        let mut command_basename: Option<String> = None;

        sc.scan_object(depth + 1, |field_key, inner| match field_key {
            Some("type") => {
                if let Some(kb) = inner.read_small_str_or_skip::<32>(depth + 2)?
                    && let Some(val) = kb.as_str()
                {
                    transport = Some(McpTransport::from_str_lossy(val));
                }
                Ok(true)
            }
            Some("command") => {
                command_basename = inner.read_basename_or_skip(depth + 2, MAX_BASENAME_CHARS)?;
                Ok(true)
            }
            // Explicitly skip env, headers, args, url, and all other fields with ZERO String alloc.
            _ => Ok(false),
        })?;

        let resolved_transport = match transport {
            Some(t) => t,
            None if command_basename.is_some() => McpTransport::Stdio,
            None => McpTransport::Unknown,
        };
        sc.record_allocated_string();
        out.insert(
            name.clone(),
            McpServerSummary {
                name,
                transport: resolved_transport,
                command_basename,
                scope,
            },
        );
        Ok(true)
    })?;
    Ok(true)
}

/// Stream-scan Claude's config JSON (`~/.claude.json`) extracting ONLY server name, transport
/// type, and command basename from global `mcpServers` and matching `projects[cwd].mcpServers`.
///
/// Unselected fields (`env`, `headers`, `args`, `url`, `oauthAccount`, `history`, other projects,
/// etc.) are skipped in-place with ZERO `String` allocations.
pub fn scan_claude_mcp_servers_with_stats(
    input: &str,
    session_cwd: Option<&Path>,
) -> Result<(Vec<McpServerSummary>, ScanStats), McpError> {
    let target_norm = session_cwd.map(|p| normalize_path_key(&p.to_string_lossy()));
    let mut global_servers: BTreeMap<String, McpServerSummary> = BTreeMap::new();
    let mut project_servers: BTreeMap<String, McpServerSummary> = BTreeMap::new();

    let mut scanner = JsonScanner::new(input);
    scanner.skip_ws();
    if scanner.peek() != Some(b'{') {
        return Err(McpError::InvalidJson);
    }

    scanner
        .scan_object(0, |top_key, sc| match top_key {
            Some("mcpServers") => {
                scan_mcp_servers_map(sc, 1, McpScope::Global, &mut global_servers)
            }
            Some("projects") => {
                let Some(ref target) = target_norm else {
                    return Ok(false);
                };
                sc.skip_ws();
                if sc.peek() != Some(b'{') {
                    return Ok(false);
                }
                sc.scan_object_keyed::<512, _>(1, |proj_key, psc| {
                    let matches = proj_key
                        .as_str()
                        .is_some_and(|raw| paths_match_normalized(raw, target));
                    if !matches {
                        return Ok(false);
                    }
                    psc.skip_ws();
                    if psc.peek() != Some(b'{') {
                        return Ok(false);
                    }
                    psc.scan_object(2, |proj_field, inner| match proj_field {
                        Some("mcpServers") => {
                            scan_mcp_servers_map(inner, 3, McpScope::Project, &mut project_servers)
                        }
                        _ => Ok(false),
                    })?;
                    Ok(true)
                })?;
                Ok(true)
            }
            _ => Ok(false),
        })
        .map_err(|_| McpError::InvalidJson)?;

    let stats = scanner.finish().map_err(|_| McpError::InvalidJson)?;

    // Merge: project-scoped definition overrides global server with the same name.
    for (name, summary) in project_servers {
        global_servers.insert(name, summary);
    }
    Ok((global_servers.into_values().collect(), stats))
}

/// Convenience wrapper returning only the sorted `McpServerSummary` list.
pub fn scan_claude_mcp_servers(
    input: &str,
    session_cwd: Option<&Path>,
) -> Result<Vec<McpServerSummary>, McpError> {
    scan_claude_mcp_servers_with_stats(input, session_cwd).map(|(list, _)| list)
}

/// Read `~/.claude.json` (read-only) and return configured MCP servers for `session_cwd`.
/// Missing config file returns `Ok(Vec::new())`.
pub fn read_claude_mcp_servers(
    config_path: &Path,
    session_cwd: Option<&Path>,
) -> Result<Vec<McpServerSummary>, McpError> {
    let meta = match fs::metadata(config_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(McpError::ReadFailed),
    };
    if meta.len() as usize > MAX_CLAUDE_CONFIG_BYTES {
        return Err(McpError::FileTooLarge);
    }
    let content = fs::read_to_string(config_path).map_err(|_| McpError::ReadFailed)?;
    scan_claude_mcp_servers(&content, session_cwd)
}

/// Read configured MCP servers from the default Claude config path (`~/.claude.json`).
pub fn read_default_claude_mcp_servers(
    session_cwd: Option<&Path>,
) -> Result<Vec<McpServerSummary>, McpError> {
    let Some(path) = default_claude_config_path() else {
        return Ok(Vec::new());
    };
    read_claude_mcp_servers(&path, session_cwd)
}

fn is_allowlisted_arg_basename(base: &str) -> bool {
    if base.is_empty() || base.len() > 64 {
        return false;
    }
    if base.starts_with('-')
        || base.starts_with('/')
        || base.contains('=')
        || base.contains('?')
        || base.contains('&')
        || base.contains(':')
        || base.contains('@')
        || base.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return false;
    }
    let lower = base.to_ascii_lowercase();
    let stem = lower
        .strip_suffix(".exe")
        .or_else(|| lower.strip_suffix(".cmd"))
        .or_else(|| lower.strip_suffix(".bat"))
        .unwrap_or(&lower);
    if matches!(
        stem,
        "npx"
            | "npm"
            | "node"
            | "python"
            | "python3"
            | "py"
            | "uv"
            | "uvx"
            | "bun"
            | "bunx"
            | "deno"
            | "pnpm"
            | "yarn"
            | "pwsh"
            | "powershell"
    ) {
        return true;
    }
    lower.ends_with(".exe") || lower.ends_with(".cmd") || lower.ends_with(".bat")
}

fn scan_mcp_runtime_hints_map(
    scanner: &mut JsonScanner<'_>,
    depth: usize,
    out: &mut BTreeMap<String, McpRuntimeHint>,
) -> Result<bool, crate::json::JsonError> {
    scanner.skip_ws();
    if scanner.peek() != Some(b'{') {
        return Ok(false);
    }
    scanner.scan_object_keyed::<128, _>(depth, |server_key, sc| {
        let Some(key_raw) = server_key.as_str() else {
            return Ok(false);
        };
        let Some(name) = sanitize_server_name(key_raw) else {
            return Ok(false);
        };
        sc.skip_ws();
        if sc.peek() != Some(b'{') {
            return Ok(false);
        }
        let mut transport: Option<McpTransport> = None;
        let mut command_basename: Option<String> = None;
        let mut first_arg_basename: Option<String> = None;

        sc.scan_object(depth + 1, |field_key, inner| match field_key {
            Some("type") => {
                if let Some(kb) = inner.read_small_str_or_skip::<32>(depth + 2)?
                    && let Some(val) = kb.as_str()
                {
                    transport = Some(McpTransport::from_str_lossy(val));
                }
                Ok(true)
            }
            Some("command") => {
                command_basename = inner.read_basename_or_skip(depth + 2, MAX_BASENAME_CHARS)?;
                Ok(true)
            }
            Some("args") => {
                inner.skip_ws();
                if inner.peek() != Some(b'[') {
                    return Ok(false);
                }
                let mut seen_items = 0usize;
                inner.scan_array(depth + 2, |asc| {
                    seen_items += 1;
                    // Inspect at most the first 3 args (e.g. `cmd /c npx ...`) for an allowlisted
                    // executable basename; skip everything else in-place without allocating.
                    if first_arg_basename.is_some() || seen_items > 3 {
                        return Ok(false);
                    }
                    if let Some(cand) = asc.read_basename_or_skip(depth + 3, MAX_BASENAME_CHARS)?
                        && is_allowlisted_arg_basename(&cand)
                    {
                        first_arg_basename = Some(cand);
                    }
                    Ok(true)
                })?;
                Ok(true)
            }
            _ => Ok(false),
        })?;

        let resolved_transport = match transport {
            Some(t) => t,
            None if command_basename.is_some() => McpTransport::Stdio,
            None => McpTransport::Unknown,
        };
        out.insert(
            name.clone(),
            McpRuntimeHint {
                name,
                transport: resolved_transport,
                command_basename,
                first_arg_basename,
            },
        );
        Ok(true)
    })?;
    Ok(true)
}

/// Stream-scan Claude's config JSON for allowlisted process-matching hints (name, transport,
/// command basename, and optional allowlisted first-arg executable basename).
pub fn scan_claude_mcp_runtime_hints(
    input: &str,
    session_cwd: Option<&Path>,
) -> Result<Vec<McpRuntimeHint>, McpError> {
    let target_norm = session_cwd.map(|p| normalize_path_key(&p.to_string_lossy()));
    let mut global_hints: BTreeMap<String, McpRuntimeHint> = BTreeMap::new();
    let mut project_hints: BTreeMap<String, McpRuntimeHint> = BTreeMap::new();

    let mut scanner = JsonScanner::new(input);
    scanner.skip_ws();
    if scanner.peek() != Some(b'{') {
        return Err(McpError::InvalidJson);
    }
    scanner
        .scan_object(0, |top_key, sc| match top_key {
            Some("mcpServers") => scan_mcp_runtime_hints_map(sc, 1, &mut global_hints),
            Some("projects") => {
                let Some(ref target) = target_norm else {
                    return Ok(false);
                };
                sc.skip_ws();
                if sc.peek() != Some(b'{') {
                    return Ok(false);
                }
                sc.scan_object_keyed::<512, _>(1, |proj_key, psc| {
                    let matches = proj_key
                        .as_str()
                        .is_some_and(|raw| paths_match_normalized(raw, target));
                    if !matches {
                        return Ok(false);
                    }
                    psc.skip_ws();
                    if psc.peek() != Some(b'{') {
                        return Ok(false);
                    }
                    psc.scan_object(2, |proj_field, inner| match proj_field {
                        Some("mcpServers") => {
                            scan_mcp_runtime_hints_map(inner, 3, &mut project_hints)
                        }
                        _ => Ok(false),
                    })?;
                    Ok(true)
                })?;
                Ok(true)
            }
            _ => Ok(false),
        })
        .map_err(|_| McpError::InvalidJson)?;

    scanner.finish().map_err(|_| McpError::InvalidJson)?;
    for (name, hint) in project_hints {
        global_hints.insert(name, hint);
    }
    Ok(global_hints.into_values().collect())
}

/// Read `~/.claude.json` (read-only) and return allowlisted process-matching hints for `session_cwd`.
pub fn read_claude_mcp_runtime_hints(
    config_path: &Path,
    session_cwd: Option<&Path>,
) -> Result<Vec<McpRuntimeHint>, McpError> {
    let meta = match fs::metadata(config_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err(McpError::ReadFailed),
    };
    if meta.len() as usize > MAX_CLAUDE_CONFIG_BYTES {
        return Err(McpError::FileTooLarge);
    }
    let content = fs::read_to_string(config_path).map_err(|_| McpError::ReadFailed)?;
    scan_claude_mcp_runtime_hints(&content, session_cwd)
}

/// Read allowlisted MCP process-matching hints from the default Claude config path (`~/.claude.json`).
pub fn read_default_claude_mcp_runtime_hints(
    session_cwd: Option<&Path>,
) -> Result<Vec<McpRuntimeHint>, McpError> {
    let Some(path) = default_claude_config_path() else {
        return Ok(Vec::new());
    };
    read_claude_mcp_runtime_hints(&path, session_cwd)
}

/// Extract raw JSON definitions for `selected` server names from `input` without decoding
/// unselected fields or constructing a DOM tree.
fn extract_selected_raw_definitions<'a>(
    input: &'a str,
    session_cwd: Option<&Path>,
    selected: &HashSet<&str>,
) -> Result<BTreeMap<String, &'a str>, McpError> {
    let target_norm = session_cwd.map(|p| normalize_path_key(&p.to_string_lossy()));
    let mut global_defs: BTreeMap<String, &'a str> = BTreeMap::new();
    let mut project_defs: BTreeMap<String, &'a str> = BTreeMap::new();

    fn capture_map<'a>(
        scanner: &mut JsonScanner<'a>,
        depth: usize,
        selected: &HashSet<&str>,
        out: &mut BTreeMap<String, &'a str>,
    ) -> Result<bool, crate::json::JsonError> {
        scanner.skip_ws();
        if scanner.peek() != Some(b'{') {
            return Ok(false);
        }
        scanner.scan_object_keyed::<128, _>(depth, |key, sc| {
            let Some(raw_name) = key.as_str() else {
                return Ok(false);
            };
            let Some(clean_name) = sanitize_server_name(raw_name) else {
                return Ok(false);
            };
            if !selected.contains(clean_name.as_str()) {
                return Ok(false);
            }
            sc.skip_ws();
            if sc.peek() != Some(b'{') {
                return Ok(false);
            }
            let raw_slice = sc.capture_raw_value(depth + 1)?;
            out.insert(clean_name, raw_slice);
            Ok(true)
        })?;
        Ok(true)
    }

    let mut scanner = JsonScanner::new(input);
    scanner.skip_ws();
    if scanner.peek() != Some(b'{') {
        return Err(McpError::InvalidJson);
    }

    scanner
        .scan_object(0, |top_key, sc| match top_key {
            Some("mcpServers") => capture_map(sc, 1, selected, &mut global_defs),
            Some("projects") => {
                let Some(ref target) = target_norm else {
                    return Ok(false);
                };
                sc.skip_ws();
                if sc.peek() != Some(b'{') {
                    return Ok(false);
                }
                sc.scan_object_keyed::<512, _>(1, |proj_key, psc| {
                    let matches = proj_key
                        .as_str()
                        .is_some_and(|raw| paths_match_normalized(raw, target));
                    if !matches {
                        return Ok(false);
                    }
                    psc.skip_ws();
                    if psc.peek() != Some(b'{') {
                        return Ok(false);
                    }
                    psc.scan_object(2, |proj_field, inner| match proj_field {
                        Some("mcpServers") => capture_map(inner, 3, selected, &mut project_defs),
                        _ => Ok(false),
                    })?;
                    Ok(true)
                })?;
                Ok(true)
            }
            _ => Ok(false),
        })
        .map_err(|_| McpError::InvalidJson)?;

    scanner.finish().map_err(|_| McpError::InvalidJson)?;

    for (name, slice) in project_defs {
        global_defs.insert(name, slice);
    }
    Ok(global_defs)
}

fn has_existing_mcp_arg(args: &[String]) -> bool {
    args.iter().any(|a| {
        a == "--mcp-config" || a.starts_with("--mcp-config=") || a == "--strict-mcp-config"
    })
}

fn write_file_atomic(target: &Path, bytes: &[u8]) -> Result<(), McpError> {
    let parent = target.parent().ok_or(McpError::WriteFailed)?;
    fs::create_dir_all(parent).map_err(|_| McpError::WriteFailed)?;
    let seq = MCP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        ".{}.tmp.{}.{seq}",
        target.file_name().and_then(|n| n.to_str()).unwrap_or("mcp"),
        std::process::id()
    );
    let tmp_path = parent.join(tmp_name);
    if fs::write(&tmp_path, bytes).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return Err(McpError::WriteFailed);
    }
    if fs::rename(&tmp_path, target).is_err() {
        // Fallback replace on Windows if target existed.
        let _ = fs::remove_file(target);
        if fs::rename(&tmp_path, target).is_err() {
            let _ = fs::remove_file(&tmp_path);
            return Err(McpError::WriteFailed);
        }
    }
    Ok(())
}

/// Prepare per-session Claude `--mcp-config <tmp> --strict-mcp-config` arguments.
///
/// - Preserves any existing user `--mcp-config` / `--strict-mcp-config` arguments untouched
///   (never reads or copies the user's `--mcp-config` file).
/// - When `selected_names` is empty, writes `{"mcpServers":{}}` so the session starts with
///   zero MCP servers loaded.
/// - When `selected_names` is non-empty, extracts ONLY those server definitions (including
///   their runtime `env`/`headers`/`args`/`url` needed by Claude) from `claude_config_path`
///   into `%LOCALAPPDATA%\Miny\tmp\claude-mcp-<session>-pid<PID>-<seq>.json`.
/// - Error messages are static and NEVER echo file contents or secrets.
pub fn prepare_claude_mcp_args(
    session_key: &str,
    claude_config_path: Option<&Path>,
    session_cwd: Option<&Path>,
    temp_dir: &Path,
    existing_args: &[String],
    selected_names: &[String],
) -> ClaudeMcpLaunch {
    if has_existing_mcp_arg(existing_args) {
        return ClaudeMcpLaunch::UserMcpConfigPreserved {
            args: existing_args.to_vec(),
            reason: "Mevcut --mcp-config/--strict-mcp-config argümanı tespit edildi; kullanıcı argümanı korundu".to_owned(),
        };
    }

    let mut payload = String::from("{\"mcpServers\":{");
    let mut applied_count = 0usize;
    let mut missing_names = Vec::new();

    if !selected_names.is_empty() {
        let selected_set: HashSet<&str> = selected_names.iter().map(String::as_str).collect();
        let raw_content = match claude_config_path {
            Some(p) => match fs::metadata(p) {
                Ok(m) if (m.len() as usize) <= MAX_CLAUDE_CONFIG_BYTES => {
                    fs::read_to_string(p).ok()
                }
                _ => None,
            },
            None => None,
        };

        let extracted = raw_content
            .as_deref()
            .and_then(|s| extract_selected_raw_definitions(s, session_cwd, &selected_set).ok())
            .unwrap_or_default();

        for name in selected_names {
            if !extracted.contains_key(name.as_str()) {
                missing_names.push(name.clone());
            }
        }
        for (idx, (name, raw_def)) in extracted.iter().enumerate() {
            if idx > 0 {
                payload.push(',');
            }
            payload.push_str(&quote_string(name));
            payload.push(':');
            payload.push_str(raw_def);
            applied_count += 1;
        }
    }
    payload.push_str("}}");

    let temp_file = claude_mcp_temp_file(temp_dir, session_key);

    if write_file_atomic(&temp_file, payload.as_bytes()).is_err() {
        return ClaudeMcpLaunch::WriteFailed {
            args: existing_args.to_vec(),
            reason:
                "Geçici MCP yapılandırma dosyası yazılamadı; oturum mevcut argümanlarla başlatıldı"
                    .to_owned(),
        };
    }

    let mut final_args = Vec::with_capacity(existing_args.len() + 3);
    final_args.extend_from_slice(existing_args);
    final_args.push("--mcp-config".to_owned());
    final_args.push(temp_file.to_string_lossy().into_owned());
    final_args.push("--strict-mcp-config".to_owned());

    ClaudeMcpLaunch::Applied {
        args: final_args,
        temp_file,
        applied_count,
        missing_names,
    }
}

/// Liveness and optional start time of a PID inspected during crash-leftover sweeping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcessStatus {
    /// Process does not exist or has already exited.
    Dead,
    /// Process is still running; `start_time` carries its OS creation time when available.
    Alive { start_time: Option<SystemTime> },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ParsedTempMcpName {
    pid: u32,
    process_start_ms: Option<u64>,
}

fn parse_temp_mcp_name(file_name: &str) -> Option<ParsedTempMcpName> {
    let body = file_name
        .strip_prefix("claude-mcp-")?
        .strip_suffix(".json")?;
    let idx = body.rfind("-pid")?;
    let after = &body[idx + 4..];
    let mut parts = after.split('-');
    let pid = parts.next()?.parse::<u32>().ok()?;
    let process_start_ms = parts
        .next()
        .and_then(|part| part.strip_prefix("ct"))
        .and_then(|digits| digits.parse::<u64>().ok());
    Some(ParsedTempMcpName {
        pid,
        process_start_ms,
    })
}

fn system_time_to_unix_ms(time: SystemTime) -> Option<u64> {
    let dur = time.duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(dur.as_millis()).ok()
}

fn abs_time_diff(a: SystemTime, b: SystemTime) -> Duration {
    a.duration_since(b)
        .or_else(|_| b.duration_since(a))
        .unwrap_or(Duration::ZERO)
}

fn default_file_timestamp(path: &Path) -> Option<SystemTime> {
    let meta = fs::metadata(path).ok()?;
    meta.created().ok().or_else(|| meta.modified().ok())
}

fn should_sweep_mcp_file<P>(
    parsed: Option<ParsedTempMcpName>,
    file_time: Option<SystemTime>,
    now: SystemTime,
    max_age: Duration,
    current_pid: u32,
    current_start_time: Option<SystemTime>,
    query_pid: &P,
) -> bool
where
    P: Fn(u32) -> ProcessStatus,
{
    let Some(meta) = parsed else {
        return true;
    };

    // 1. Hard age cap: files at or above `max_age` (default 24h) are always swept.
    if let Some(ft) = file_time
        && let Ok(age) = now.duration_since(ft)
        && age >= max_age
    {
        return true;
    }
    if file_time.is_none()
        && let Some(recorded_ms) = meta.process_start_ms
        && let Some(recorded_start) = UNIX_EPOCH.checked_add(Duration::from_millis(recorded_ms))
        && let Ok(age) = now.duration_since(recorded_start)
        && age >= max_age
    {
        return true;
    }

    // 2. PID liveness and reuse detection (handles both sibling PIDs and reused current PID).
    let status = if meta.pid == current_pid {
        ProcessStatus::Alive {
            start_time: current_start_time,
        }
    } else {
        query_pid(meta.pid)
    };

    match status {
        ProcessStatus::Dead => true,
        ProcessStatus::Alive { start_time } => {
            if let Some(proc_start) = start_time {
                // 2a. Embedded process creation time mismatch -> PID was reused.
                if let Some(recorded_ms) = meta.process_start_ms
                    && let Some(recorded_start) =
                        UNIX_EPOCH.checked_add(Duration::from_millis(recorded_ms))
                    && abs_time_diff(proc_start, recorded_start) > START_TIME_TOLERANCE
                {
                    return true;
                }
                // 2b. Live process started AFTER the file was created -> PID was reused
                //     (also protects legacy filenames without `-ct<ms>`).
                if let Some(ft) = file_time
                    && let Some(limit) = ft.checked_add(START_TIME_TOLERANCE)
                    && proc_start > limit
                {
                    return true;
                }
            }
            false
        }
    }
}

/// A new file name for `--mcp-config` in the form that [`cleanup_stale_mcp_configs`] removes after
/// a crash.
pub fn claude_mcp_temp_file(temp_dir: &Path, session_key: &str) -> PathBuf {
    let mut stem: String = session_key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if stem.is_empty() {
        stem.push_str("session");
    }
    let seq = MCP_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    match current_process_start_time().and_then(system_time_to_unix_ms) {
        Some(ct_ms) => temp_dir.join(format!("claude-mcp-{stem}-pid{pid}-ct{ct_ms}-{seq}.json")),
        None => temp_dir.join(format!("claude-mcp-{stem}-pid{pid}-{seq}.json")),
    }
}

/// Sweep leftover `claude-mcp-*.json` files left behind by crashed Miny processes.
///
/// Handles dead PIDs, PID reuse (via embedded creation time + `GetProcessTimes`), and an
/// unconditional 24-hour max-age cap (`DEFAULT_MCP_TEMP_MAX_AGE`).
pub fn cleanup_stale_mcp_configs(temp_dir: &Path) -> usize {
    cleanup_stale_mcp_configs_with_clock(
        temp_dir,
        SystemTime::now(),
        DEFAULT_MCP_TEMP_MAX_AGE,
        std::process::id(),
        current_process_start_time(),
        query_process_status,
        default_file_timestamp,
    )
}

/// Testable stale MCP temp-file sweeper accepting a simple PID-liveness predicate.
pub fn cleanup_stale_mcp_configs_with<F>(temp_dir: &Path, is_pid_alive: F) -> usize
where
    F: Fn(u32) -> bool,
{
    cleanup_stale_mcp_configs_with_clock(
        temp_dir,
        SystemTime::now(),
        DEFAULT_MCP_TEMP_MAX_AGE,
        std::process::id(),
        None,
        |pid| {
            if is_pid_alive(pid) {
                ProcessStatus::Alive { start_time: None }
            } else {
                ProcessStatus::Dead
            }
        },
        default_file_timestamp,
    )
}

/// Fully injectable stale MCP temp-file sweeper for deterministic PID-reuse and max-age testing.
pub fn cleanup_stale_mcp_configs_with_clock<P, T>(
    temp_dir: &Path,
    now: SystemTime,
    max_age: Duration,
    current_pid: u32,
    current_start_time: Option<SystemTime>,
    query_pid: P,
    file_timestamp: T,
) -> usize
where
    P: Fn(u32) -> ProcessStatus,
    T: Fn(&Path) -> Option<SystemTime>,
{
    let Ok(entries) = fs::read_dir(temp_dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with("claude-mcp-") || !name_str.ends_with(".json") {
            continue;
        }
        let path = entry.path();
        let parsed = parse_temp_mcp_name(name_str);
        let file_time = file_timestamp(&path);
        if should_sweep_mcp_file(
            parsed,
            file_time,
            now,
            max_age,
            current_pid,
            current_start_time,
            &query_pid,
        ) && fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

#[cfg(windows)]
fn filetime_to_system_time(low: u32, high: u32) -> Option<SystemTime> {
    const WINDOWS_TO_UNIX_EPOCH_100NS: u64 = 116_444_736_000_000_000;
    let ticks = (u64::from(high) << 32) | u64::from(low);
    let unix_100ns = ticks.checked_sub(WINDOWS_TO_UNIX_EPOCH_100NS)?;
    let secs = unix_100ns / 10_000_000;
    let nanos = ((unix_100ns % 10_000_000) * 100) as u32;
    UNIX_EPOCH.checked_add(Duration::new(secs, nanos))
}

#[cfg(windows)]
pub(crate) fn current_process_start_time() -> Option<SystemTime> {
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetProcessTimes(
            handle: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
    }

    let mut creation = FileTime::default();
    let mut exit = FileTime::default();
    let mut kernel = FileTime::default();
    let mut user = FileTime::default();
    let ok = unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        )
    };
    if ok == 0 {
        return None;
    }
    filetime_to_system_time(creation.low, creation.high)
}

#[cfg(not(windows))]
pub(crate) fn current_process_start_time() -> Option<SystemTime> {
    None
}

/// Whether process `pid` is known to be gone. Always `false` where this cannot be told.
pub fn process_has_ended(pid: u32) -> bool {
    cfg!(windows) && query_process_status(pid) == ProcessStatus::Dead
}

#[cfg(windows)]
pub(crate) fn query_process_status(pid: u32) -> ProcessStatus {
    use std::ffi::c_void;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn GetExitCodeProcess(handle: *mut c_void, exit_code: *mut u32) -> i32;
        fn GetProcessTimes(
            handle: *mut c_void,
            creation: *mut FileTime,
            exit: *mut FileTime,
            kernel: *mut FileTime,
            user: *mut FileTime,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    if pid == 0 {
        return ProcessStatus::Dead;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return ProcessStatus::Dead;
        }
        let mut code = 0u32;
        let exit_ok = GetExitCodeProcess(handle, &mut code) != 0;
        if !exit_ok || code != STILL_ACTIVE {
            let _ = CloseHandle(handle);
            return ProcessStatus::Dead;
        }
        let mut creation = FileTime::default();
        let mut exit = FileTime::default();
        let mut kernel = FileTime::default();
        let mut user = FileTime::default();
        let times_ok =
            GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) != 0;
        let _ = CloseHandle(handle);
        let start_time = if times_ok {
            filetime_to_system_time(creation.low, creation.high)
        } else {
            None
        };
        ProcessStatus::Alive { start_time }
    }
}

#[cfg(not(windows))]
pub(crate) fn query_process_status(pid: u32) -> ProcessStatus {
    if pid == std::process::id() {
        ProcessStatus::Alive { start_time: None }
    } else {
        ProcessStatus::Dead
    }
}
