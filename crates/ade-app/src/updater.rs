//! Update check and staged self-update for installed Miny builds.
//!
//! * One HTTPS request to the GitHub Releases API (via the `curl.exe` that ships with Windows,
//!   so no TLS crate is needed), at most every 12 hours, opt out with `MINY_NO_UPDATE_CHECK=1`.
//! * Only the official release asset (`Miny-Setup-x.y.z.exe` from `github.com/sekullar/miny`) is
//!   ever downloaded, and its SHA-256 must match the checksum published in the release notes.
//! * The installer runs silently AFTER Miny has exited (a small hidden helper waits for the
//!   process), installs over the current install folder and starts Miny again.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use ade_transcript::json::{JsonValue, parse};

pub const REPO: &str = "sekullar/miny";
const DOWNLOAD_PREFIX: &str = "https://github.com/sekullar/miny/releases/download/";
const PAGE_PREFIX: &str = "https://github.com/sekullar/miny/releases";
const CHECK_INTERVAL_SECS: u64 = 12 * 3600;
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateOffer {
    pub version: String,
    pub asset_url: String,
    pub asset_name: String,
    /// Lower-case hex SHA-256 published in the release notes for the asset.
    pub sha256: Option<String>,
    pub page_url: String,
}

pub fn current_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Up to four numeric parts. A fourth part is a patch release: `0.1.9.1` (tags, installers) and
/// `0.1.9-1` (Cargo cannot hold four parts) are the same version. A non-numeric suffix such as
/// `-beta` is ignored.
pub fn parse_version(v: &str) -> Option<(u64, u64, u64, u64)> {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let core = v.split('+').next()?;
    let mut it = core.split(['.', '-']).map(|p| p.parse::<u64>().ok());
    Some((
        it.next()??,
        it.next().flatten().unwrap_or(0),
        it.next().flatten().unwrap_or(0),
        it.next().flatten().unwrap_or(0),
    ))
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

fn valid_asset(url: &str, name: &str) -> bool {
    let name_ok = name.starts_with("Miny-Setup-")
        && name.ends_with(".exe")
        && name.len() <= 40
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.');
    name_ok && url.starts_with(DOWNLOAD_PREFIX) && url.ends_with(name) && !url.contains("..")
}

/// `<64 hex>  Miny-Setup-0.1.0.exe` (as written in the release notes).
pub fn hash_from_notes(body: &str, asset_name: &str) -> Option<String> {
    for line in body.lines() {
        let line = line.trim().trim_matches('`').trim();
        if !line.contains(asset_name) {
            continue;
        }
        let hash: String = line
            .trim_start_matches('`')
            .chars()
            .take_while(char::is_ascii_hexdigit)
            .collect();
        if hash.len() == 64 {
            return Some(hash.to_ascii_lowercase());
        }
    }
    None
}

fn get<'a>(v: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match v {
        JsonValue::Object(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn get_str<'a>(v: &'a JsonValue, key: &str) -> Option<&'a str> {
    match get(v, key)? {
        JsonValue::String(s) => Some(s.as_str()),
        _ => None,
    }
}

fn get_bool(v: &JsonValue, key: &str) -> bool {
    matches!(get(v, key), Some(JsonValue::Bool(true)))
}

/// Parse the GitHub "latest release" JSON into an offer (ignores drafts/pre-releases).
pub fn parse_release(json: &str) -> Option<UpdateOffer> {
    let v = parse(json).ok()?;
    if get_bool(&v, "draft") || get_bool(&v, "prerelease") {
        return None;
    }
    let tag = get_str(&v, "tag_name")?;
    parse_version(tag)?;
    let body = get_str(&v, "body").unwrap_or("");
    let JsonValue::Array(assets) = get(&v, "assets")? else {
        return None;
    };
    for a in assets {
        let (Some(name), Some(url)) = (get_str(a, "name"), get_str(a, "browser_download_url"))
        else {
            continue;
        };
        if valid_asset(url, name) {
            return Some(UpdateOffer {
                version: tag.trim_start_matches(['v', 'V']).to_owned(),
                asset_url: url.to_owned(),
                asset_name: name.to_owned(),
                sha256: hash_from_notes(body, name),
                page_url: get_str(&v, "html_url")
                    .filter(|u| u.starts_with(PAGE_PREFIX))
                    .unwrap_or(PAGE_PREFIX)
                    .to_owned(),
            });
        }
    }
    None
}

fn base_command(program: &str) -> Command {
    #[allow(unused_mut)]
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

fn state_file() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("Miny").join("update-check.txt")
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn disabled() -> bool {
    std::env::var_os("MINY_NO_UPDATE_CHECK").is_some()
}

pub fn check_due() -> bool {
    if disabled() {
        return false;
    }
    let last = std::fs::read_to_string(state_file())
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    now_secs().saturating_sub(last) >= CHECK_INTERVAL_SECS
}

fn mark_checked() {
    let f = state_file();
    if let Some(dir) = f.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(f, now_secs().to_string());
}

/// Ask GitHub for the latest release. `Ok(None)` when already up to date.
pub fn fetch_latest() -> Result<Option<UpdateOffer>, String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let out = base_command("curl.exe")
        .args([
            "-sS",
            "-L",
            "--fail",
            "--max-time",
            "15",
            "-H",
            "User-Agent: Miny",
            "-H",
            "Accept: application/vnd.github+json",
            &url,
        ])
        .output()
        .map_err(|_| "curl.exe çalıştırılamadı".to_owned())?;
    mark_checked();
    if !out.status.success() {
        return Err("Sürüm bilgisi alınamadı".to_owned());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Ok(parse_release(&text).filter(|o| is_newer(&o.version, current_version())))
}

/// The install folder when this process runs from an installed copy (`Uninstall Miny.exe` beside it).
pub fn installed_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.to_path_buf();
    dir.join("Uninstall Miny.exe").is_file().then_some(dir)
}

fn sha256_of(path: &Path) -> Option<String> {
    let out = base_command("certutil.exe")
        .args(["-hashfile"])
        .arg(path)
        .arg("SHA256")
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().nth(1)?;
    let hash: String = line.chars().filter(char::is_ascii_hexdigit).collect();
    (hash.len() == 64).then(|| hash.to_ascii_lowercase())
}

fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// Download + verify the installer, then start a hidden helper that waits for this process to
/// exit, runs the silent installer into `install_dir` and starts Miny again.
pub fn stage_update(offer: &UpdateOffer, install_dir: &Path, miny_pid: u32) -> Result<(), String> {
    if !valid_asset(&offer.asset_url, &offer.asset_name) {
        return Err("Geçersiz güncelleme dosyası".to_owned());
    }
    let expected = offer
        .sha256
        .clone()
        .ok_or_else(|| "Sürüm notunda sağlama toplamı yok; güvenlik için indirilmedi".to_owned())?;
    let dir = std::env::temp_dir().join("Miny-update");
    std::fs::create_dir_all(&dir).map_err(|_| "Geçici klasör oluşturulamadı".to_owned())?;
    let setup = dir.join(&offer.asset_name);
    let _ = std::fs::remove_file(&setup);
    let status = base_command("curl.exe")
        .args(["-sS", "-L", "--fail", "--max-time", "600", "-H", "User-Agent: Miny", "-o"])
        .arg(&setup)
        .arg(&offer.asset_url)
        .status()
        .map_err(|_| "İndirme başlatılamadı".to_owned())?;
    if !status.success() {
        let _ = std::fs::remove_file(&setup);
        return Err("İndirme başarısız".to_owned());
    }
    match sha256_of(&setup) {
        Some(h) if h == expected => {}
        _ => {
            let _ = std::fs::remove_file(&setup);
            return Err("Sağlama toplamı uyuşmuyor; güncelleme iptal edildi".to_owned());
        }
    }
    let script = format!(
        "$ErrorActionPreference='SilentlyContinue'; \
         try {{ Wait-Process -Id {pid} -Timeout 900 }} catch {{}}; \
         if (Get-Process -Id {pid} -ErrorAction SilentlyContinue) {{ exit }}; \
         Start-Sleep -Milliseconds 800; \
         Start-Process -FilePath {setup} -ArgumentList '/S',{dirarg} -Wait; \
         Start-Process -FilePath {exe}",
        pid = miny_pid,
        setup = ps_quote(&setup.to_string_lossy()),
        dirarg = ps_quote(&format!("/D={}", install_dir.to_string_lossy())),
        exe = ps_quote(&install_dir.join("Miny.exe").to_string_lossy()),
    );
    let mut cmd = Command::new("powershell.exe");
    cmd.args([
        "-NoProfile",
        "-ExecutionPolicy",
        "Bypass",
        "-WindowStyle",
        "Hidden",
        "-Command",
        &script,
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
    cmd.spawn()
        .map(|_| ())
        .map_err(|_| "Kurulum yardımcısı başlatılamadı".to_owned())
}

/// Open the official releases page in the default browser (only for github.com/sekullar/miny).
pub fn open_release_page(url: &str) {
    let url = if url.starts_with(PAGE_PREFIX) { url } else { PAGE_PREFIX };
    let mut cmd = Command::new("rundll32.exe");
    cmd.args(["url.dll,FileProtocolHandler", url]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let _ = cmd.spawn();
}

#[cfg(test)]
mod tests {
    use super::*;

    const HASH: &str = "0abe3b8f8509c55295f5a1337642b8c15e68a12149c53288fb0b1392bb484f0d";

    fn release_json(tag: &str, prerelease: bool, url: &str, name: &str) -> String {
        format!(
            r#"{{"tag_name":"{tag}","draft":false,"prerelease":{prerelease},"html_url":"https://github.com/sekullar/miny/releases/tag/{tag}","body":"notes\n`{HASH}`  Miny-Setup-0.2.0.exe\n","assets":[{{"name":"{name}","browser_download_url":"{url}"}}]}}"#
        )
    }

    #[test]
    fn version_compare() {
        assert!(is_newer("v0.1.1", "0.1.0"));
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.1.1"));
        assert!(!is_newer("garbage", "0.1.0"));
        assert_eq!(parse_version("v1.2.3-beta"), Some((1, 2, 3, 0)));
        assert_eq!(parse_version("v0.1.9.1"), Some((0, 1, 9, 1)));
        assert_eq!(parse_version("0.1.9-1"), Some((0, 1, 9, 1)));
        assert!(is_newer("v0.1.9.1", "0.1.9"));
        assert!(!is_newer("v0.1.9.1", "0.1.9-1"));
        assert!(is_newer("0.1.10", "0.1.9.1"));
    }

    #[test]
    fn parses_official_release_with_checksum() {
        let url = "https://github.com/sekullar/miny/releases/download/v0.2.0/Miny-Setup-0.2.0.exe";
        let o = parse_release(&release_json("v0.2.0", false, url, "Miny-Setup-0.2.0.exe")).unwrap();
        assert_eq!(o.version, "0.2.0");
        assert_eq!(o.sha256.as_deref(), Some(HASH));
        assert_eq!(o.asset_url, url);
    }

    #[test]
    fn rejects_prerelease_foreign_urls_and_odd_names() {
        let ok = "https://github.com/sekullar/miny/releases/download/v0.2.0/Miny-Setup-0.2.0.exe";
        assert!(parse_release(&release_json("v0.2.0", true, ok, "Miny-Setup-0.2.0.exe")).is_none());
        let evil = "https://evil.example/Miny-Setup-0.2.0.exe";
        assert!(parse_release(&release_json("v0.2.0", false, evil, "Miny-Setup-0.2.0.exe")).is_none());
        let other = "https://github.com/someone/else/releases/download/v1/Miny-Setup-0.2.0.exe";
        assert!(parse_release(&release_json("v0.2.0", false, other, "Miny-Setup-0.2.0.exe")).is_none());
        let odd = "https://github.com/sekullar/miny/releases/download/v0.2.0/x.exe";
        assert!(parse_release(&release_json("v0.2.0", false, odd, "x.exe")).is_none());
        assert!(parse_release("not json").is_none());
    }

    #[test]
    fn extracts_hash_only_for_the_named_asset() {
        let body = format!("`{HASH}`  Miny-Setup-0.1.0.exe\n`{}`  other.zip", "f".repeat(64));
        assert_eq!(hash_from_notes(&body, "Miny-Setup-0.1.0.exe").as_deref(), Some(HASH));
        assert_eq!(hash_from_notes("no hashes here", "Miny-Setup-0.1.0.exe"), None);
    }

    #[test]
    fn powershell_quoting_doubles_single_quotes() {
        assert_eq!(ps_quote("a'b"), "'a''b'");
    }

    #[test]
    fn staging_refuses_without_a_published_checksum() {
        let offer = UpdateOffer {
            version: "9.9.9".into(),
            asset_url: "https://github.com/sekullar/miny/releases/download/v9.9.9/Miny-Setup-9.9.9.exe".into(),
            asset_name: "Miny-Setup-9.9.9.exe".into(),
            sha256: None,
            page_url: PAGE_PREFIX.into(),
        };
        let err = stage_update(&offer, Path::new("C:\\x"), 1).unwrap_err();
        assert!(err.contains("sağlama"), "{err}");
    }
}
