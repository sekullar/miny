//! Pure Windows folder path normalization, validation, and drag-and-drop resolution.
//!
//! Rules:
//! - Converts forward slashes (`/`) to Windows backslashes (`\`).
//! - Strips surrounding whitespace and matching quotes (`"..."` / `'...'`, e.g. Explorer "Copy as path").
//! - Removes redundant consecutive separators while preserving UNC (`\\server\share`) and
//!   extended-length (`\\?\C:\...`, `\\?\UNC\...`) prefixes.
//! - Strips trailing separators except required roots (`C:\`, `\\?\C:\`).
//! - NEVER expands `~` or environment variables (`%USERPROFILE%`, `$HOME`, etc.).
//! - Accepts UNC paths (`\\server\share`, `//server/share/folder`).

use std::path::{Path, PathBuf};

/// Minimal filesystem probe classification so validation/drop logic can be tested purely.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FsKind {
    Directory,
    File,
    Missing,
}

/// Result of validating a user-typed or pasted folder path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderCheck {
    Valid(String),
    Empty,
    InvalidSyntax(&'static str),
    NotADirectory(String),
    Missing(String),
}

impl FolderCheck {
    pub fn normalized_path(&self) -> Option<&str> {
        match self {
            FolderCheck::Valid(p) | FolderCheck::NotADirectory(p) | FolderCheck::Missing(p) => {
                Some(p.as_str())
            }
            FolderCheck::Empty | FolderCheck::InvalidSyntax(_) => None,
        }
    }

    pub fn hint_tr(&self) -> Option<&'static str> {
        match self {
            FolderCheck::Valid(_) => None,
            FolderCheck::Empty => Some("Klasör yolu boş"),
            FolderCheck::InvalidSyntax(msg) => Some(msg),
            FolderCheck::NotADirectory(_) => Some("Bu bir dosya, klasör değil"),
            FolderCheck::Missing(_) => Some("Klasör bulunamadı"),
        }
    }
}

/// Normalize a user-supplied Windows folder path string without touching the filesystem or
/// expanding `~` / environment variables.
pub fn normalize_windows_folder_path(raw: &str) -> String {
    let mut s = raw.trim();
    loop {
        let quoted = s.len() >= 2
            && ((s.starts_with('"') && s.ends_with('"'))
                || (s.starts_with('\'') && s.ends_with('\'')));
        let unwrapped = quoted.then(|| &s[1..s.len() - 1]);
        match unwrapped {
            Some(inner) => s = inner.trim(),
            None => break,
        }
    }
    if s.is_empty() {
        return String::new();
    }

    let replaced: String = s
        .chars()
        .map(|ch| if ch == '/' { '\\' } else { ch })
        .collect();

    // Detect and preserve Windows extended-length or UNC prefix.
    let (prefix, rest) = if let Some(r) = replaced.strip_prefix(r"\\?\UNC\") {
        (r"\\?\UNC\", r)
    } else if let Some(r) = replaced.strip_prefix(r"\\?\") {
        (r"\\?\", r)
    } else if let Some(r) = replaced.strip_prefix(r"\\") {
        (r"\\", r)
    } else {
        ("", replaced.as_str())
    };

    // Collapse consecutive backslashes in the remainder.
    let mut collapsed = String::with_capacity(replaced.len());
    collapsed.push_str(prefix);
    let mut prev_sep = !prefix.is_empty();
    for ch in rest.chars() {
        if ch == '\\' {
            if !prev_sep {
                collapsed.push('\\');
                prev_sep = true;
            }
        } else {
            collapsed.push(ch);
            prev_sep = false;
        }
    }

    // Strip trailing backslashes while preserving required Windows roots (`C:\`, `\\?\C:\`).
    while collapsed.ends_with('\\') {
        if is_required_root(&collapsed) {
            break;
        }
        collapsed.pop();
    }

    collapsed
}

fn is_required_root(path: &str) -> bool {
    let b = path.as_bytes();
    // Standard drive root: `C:\`
    if b.len() == 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
        return true;
    }
    // Extended-length drive root: `\\?\C:\`
    if b.len() == 7
        && path.starts_with(r"\\?\")
        && b[4].is_ascii_alphabetic()
        && b[5] == b':'
        && b[6] == b'\\'
    {
        return true;
    }
    // Preserve bare prefix tokens (`\\`, `\\?\`, `\\?\UNC\`) so syntax check can classify them.
    path == r"\\" || path == r"\\?\" || path == r"\\?\UNC\"
}

/// Basic Windows path syntax validation (rejects NUL, illegal wildcard/control chars,
/// malformed colons, and incomplete UNC roots without a share name).
fn check_windows_path_syntax(norm: &str) -> Result<(), &'static str> {
    if norm.is_empty() {
        return Err("Klasör yolu boş");
    }
    if norm.chars().any(|ch| ch == '\0' || ch.is_control()) {
        return Err("Geçersiz klasör yolu");
    }

    let (body, allow_drive_colon_at) = if let Some(r) = norm.strip_prefix(r"\\?\UNC\") {
        if !has_unc_server_and_share(r) {
            return Err("Eksik ağ yolu");
        }
        (r, None)
    } else if let Some(r) = norm.strip_prefix(r"\\?\") {
        (r, Some(1usize))
    } else if let Some(r) = norm.strip_prefix(r"\\") {
        if !has_unc_server_and_share(r) {
            return Err("Eksik ağ yolu");
        }
        (r, None)
    } else {
        (norm, Some(1usize))
    };

    for (byte_idx, ch) in body.char_indices() {
        match ch {
            '<' | '>' | '"' | '|' | '?' | '*' => return Err("Geçersiz klasör yolu"),
            ':' => {
                let valid_drive = allow_drive_colon_at == Some(byte_idx)
                    && body.as_bytes().first().is_some_and(u8::is_ascii_alphabetic);
                if !valid_drive {
                    return Err("Geçersiz klasör yolu");
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn has_unc_server_and_share(after_unc_prefix: &str) -> bool {
    let mut parts = after_unc_prefix.split('\\').filter(|seg| !seg.is_empty());
    parts.next().is_some() && parts.next().is_some()
}

/// Real filesystem probe using `std::fs::metadata` (supports long paths via `\\?\` when needed).
pub fn probe_fs_path(path: &Path) -> FsKind {
    if let Ok(meta) = std::fs::metadata(path) {
        return if meta.is_dir() {
            FsKind::Directory
        } else {
            FsKind::File
        };
    }
    #[cfg(windows)]
    {
        let s = path.to_string_lossy();
        if s.len() >= 248 && !s.starts_with(r"\\?\") {
            let extended = if let Some(unc) = s.strip_prefix(r"\\") {
                format!(r"\\?\UNC\{unc}")
            } else if s.as_bytes().get(1) == Some(&b':') {
                format!(r"\\?\{s}")
            } else {
                String::new()
            };
            if !extended.is_empty()
                && let Ok(meta) = std::fs::metadata(&extended)
            {
                return if meta.is_dir() {
                    FsKind::Directory
                } else {
                    FsKind::File
                };
            }
        }
    }
    FsKind::Missing
}

/// Pure folder path validation parameterized by filesystem probe `probe`.
pub fn validate_folder_path_with<F>(raw: &str, probe: F) -> FolderCheck
where
    F: Fn(&Path) -> FsKind,
{
    let norm = normalize_windows_folder_path(raw);
    if norm.is_empty() {
        return FolderCheck::Empty;
    }
    if let Err(msg) = check_windows_path_syntax(&norm) {
        return FolderCheck::InvalidSyntax(msg);
    }
    match probe(Path::new(&norm)) {
        FsKind::Directory => FolderCheck::Valid(norm),
        FsKind::File => FolderCheck::NotADirectory(norm),
        FsKind::Missing => FolderCheck::Missing(norm),
    }
}

/// Validate a folder path against the local filesystem.
pub fn validate_folder_path(raw: &str) -> FolderCheck {
    validate_folder_path_with(raw, probe_fs_path)
}

/// Pure drag-and-drop path resolution: directory stays as-is, file resolves to its parent directory.
pub fn resolve_dropped_folder_with<F>(raw: &Path, probe: F) -> Result<String, &'static str>
where
    F: Fn(&Path) -> FsKind,
{
    let raw_str = raw.to_string_lossy();
    let norm = normalize_windows_folder_path(&raw_str);
    if norm.is_empty() {
        return Err("Bırakılan yol boş.");
    }
    check_windows_path_syntax(&norm)?;
    match probe(Path::new(&norm)) {
        FsKind::Directory => Ok(norm),
        FsKind::File => {
            let parent = Path::new(&norm)
                .parent()
                .ok_or("Dosyanın üst klasörü bulunamadı.")?;
            let parent_norm = normalize_windows_folder_path(&parent.to_string_lossy());
            if parent_norm.is_empty() {
                return Err("Dosyanın üst klasörü bulunamadı.");
            }
            if probe(Path::new(&parent_norm)) == FsKind::Directory {
                Ok(parent_norm)
            } else {
                Err("Üst klasöre erişilemedi.")
            }
        }
        FsKind::Missing => Err("Bırakılan klasör bulunamadı veya erişilemiyor."),
    }
}

/// Resolve a dropped file or folder against the real filesystem.
pub fn resolve_dropped_folder(raw: &Path) -> Result<String, &'static str> {
    resolve_dropped_folder_with(raw, probe_fs_path)
}

/// Choose the initial directory for the native OS folder dialog:
/// 1. Current valid folder in the picker input (or its parent if it points to a file),
/// 2. Else the first existing folder in `recent`,
/// 3. Else `user_profile` if it exists.
pub fn pick_initial_folder_with<F>(
    field_text: &str,
    recent: &[String],
    user_profile: Option<&Path>,
    probe: F,
) -> Option<PathBuf>
where
    F: Fn(&Path) -> FsKind,
{
    let field_norm = normalize_windows_folder_path(field_text);
    if !field_norm.is_empty() && check_windows_path_syntax(&field_norm).is_ok() {
        match probe(Path::new(&field_norm)) {
            FsKind::Directory => return Some(PathBuf::from(field_norm)),
            FsKind::File => {
                if let Some(parent) = Path::new(&field_norm).parent() {
                    let parent_norm = normalize_windows_folder_path(&parent.to_string_lossy());
                    if !parent_norm.is_empty()
                        && probe(Path::new(&parent_norm)) == FsKind::Directory
                    {
                        return Some(PathBuf::from(parent_norm));
                    }
                }
            }
            FsKind::Missing => {}
        }
    }

    for entry in recent {
        let norm = normalize_windows_folder_path(entry);
        if !norm.is_empty()
            && check_windows_path_syntax(&norm).is_ok()
            && probe(Path::new(&norm)) == FsKind::Directory
        {
            return Some(PathBuf::from(norm));
        }
    }

    if let Some(profile) = user_profile {
        let norm = normalize_windows_folder_path(&profile.to_string_lossy());
        if !norm.is_empty() && probe(Path::new(&norm)) == FsKind::Directory {
            return Some(PathBuf::from(norm));
        }
    }

    None
}

/// Resolve initial folder for the OS dialog against the real filesystem.
pub fn pick_initial_folder(field_text: &str, recent: &[String]) -> Option<PathBuf> {
    let profile = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    pick_initial_folder_with(field_text, recent, profile.as_deref(), probe_fs_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn normalizes_quotes_slashes_trailing_separators_unc_unicode_and_long_paths() {
        // Quoted pasted paths (Explorer "Copy as path")
        assert_eq!(
            normalize_windows_folder_path(r#"  "C:\projeler\Miny\"  "#),
            r"C:\projeler\Miny"
        );
        assert_eq!(
            normalize_windows_folder_path("'C:/projeler/Miny///'"),
            r"C:\projeler\Miny"
        );

        // Forward slashes & redundant separators
        assert_eq!(
            normalize_windows_folder_path("C:/Users/dev//projects///Miny/"),
            r"C:\Users\dev\projects\Miny"
        );

        // Drive root keeps trailing backslash
        assert_eq!(normalize_windows_folder_path("C:/"), r"C:\");
        assert_eq!(normalize_windows_folder_path(r"C:\\\"), r"C:\");
        assert_eq!(normalize_windows_folder_path(r"\\?\C:\"), r"\\?\C:\");
        assert_eq!(normalize_windows_folder_path(r"\\?\C:\foo\"), r"\\?\C:\foo");

        // UNC paths accepted and normalized
        assert_eq!(
            normalize_windows_folder_path("//fileserver/shared/projeler/Miny/"),
            r"\\fileserver\shared\projeler\Miny"
        );
        assert_eq!(
            normalize_windows_folder_path(r"  \\fileserver\\shared\\  "),
            r"\\fileserver\shared"
        );
        assert_eq!(
            normalize_windows_folder_path(r"\\?\UNC\fileserver\shared\sub\"),
            r"\\?\UNC\fileserver\shared\sub"
        );

        // Unicode (Turkish) and spaces preserved faithfully
        assert_eq!(
            normalize_windows_folder_path(r#" "C:/Çalışma Klasörü/Özel İsim (v2)/" "#),
            r"C:\Çalışma Klasörü\Özel İsim (v2)"
        );

        // Very long path (> 320 chars) normalized without truncation or panic
        let deep = format!("C:/{}", (0..25).map(|i| format!("uzun_klasor_{i:02}")).collect::<Vec<_>>().join("/"));
        let norm_deep = normalize_windows_folder_path(&format!("\"{deep}/\""));
        assert!(norm_deep.len() > 300);
        assert!(norm_deep.starts_with(r"C:\uzun_klasor_00\"));
        assert!(!norm_deep.ends_with('\\'));
        assert!(!norm_deep.contains('/'));

        // NEVER expands `~` or environment variables
        let tilde = normalize_windows_folder_path("~/projeler/Miny/");
        assert_eq!(tilde, r"~\projeler\Miny");
        assert!(!tilde.contains("Users"));
        let env_var = normalize_windows_folder_path("%USERPROFILE%/Desktop/");
        assert_eq!(env_var, r"%USERPROFILE%\Desktop");
    }

    #[test]
    fn validates_existing_missing_file_unc_and_invalid_syntax_purely() {
        let mut fs_map = HashMap::new();
        fs_map.insert(r"C:\projeler\Miny".to_string(), FsKind::Directory);
        fs_map.insert(r"\\nas\code\repo".to_string(), FsKind::Directory);
        fs_map.insert(r"C:\projeler\Miny\README.md".to_string(), FsKind::File);

        let probe = |p: &Path| -> FsKind {
            fs_map
                .get(&p.to_string_lossy().to_string())
                .copied()
                .unwrap_or(FsKind::Missing)
        };

        assert_eq!(
            validate_folder_path_with(r#" "C:/projeler/Miny/" "#, probe),
            FolderCheck::Valid(r"C:\projeler\Miny".into())
        );
        assert_eq!(
            validate_folder_path_with("//nas/code/repo/", probe),
            FolderCheck::Valid(r"\\nas\code\repo".into())
        );
        assert_eq!(
            validate_folder_path_with(r"C:\projeler\Miny\README.md", probe),
            FolderCheck::NotADirectory(r"C:\projeler\Miny\README.md".into())
        );
        assert_eq!(
            validate_folder_path_with(r"C:\yok\klasor", probe),
            FolderCheck::Missing(r"C:\yok\klasor".into())
        );
        assert_eq!(validate_folder_path_with("   ", probe), FolderCheck::Empty);
        assert!(matches!(
            validate_folder_path_with(r"\\onlyserver", probe),
            FolderCheck::InvalidSyntax(_)
        ));
        assert!(matches!(
            validate_folder_path_with("C:\\bad*name", probe),
            FolderCheck::InvalidSyntax(_)
        ));
        assert!(matches!(
            validate_folder_path_with("C:\\bad\0path", probe),
            FolderCheck::InvalidSyntax(_)
        ));
    }

    #[test]
    fn resolves_dropped_directory_file_to_parent_and_rejects_missing() {
        let mut fs_map = HashMap::new();
        fs_map.insert(r"C:\Çalışma Klasörü\Proje".to_string(), FsKind::Directory);
        fs_map.insert(
            r"C:\Çalışma Klasörü\Proje\main.rs".to_string(),
            FsKind::File,
        );
        let probe = |p: &Path| -> FsKind {
            fs_map
                .get(&p.to_string_lossy().to_string())
                .copied()
                .unwrap_or(FsKind::Missing)
        };

        // Directory dropped -> normalized directory
        assert_eq!(
            resolve_dropped_folder_with(Path::new("C:/Çalışma Klasörü/Proje/"), probe),
            Ok(r"C:\Çalışma Klasörü\Proje".into())
        );
        // File dropped -> parent directory
        assert_eq!(
            resolve_dropped_folder_with(Path::new("C:/Çalışma Klasörü/Proje/main.rs"), probe),
            Ok(r"C:\Çalışma Klasörü\Proje".into())
        );
        // Missing path -> error
        assert!(resolve_dropped_folder_with(Path::new(r"C:\olmayan\yol"), probe).is_err());
    }

    #[test]
    fn selects_initial_folder_with_field_then_recent_then_profile_priority() {
        let mut fs_map = HashMap::new();
        fs_map.insert(r"C:\field\dir".to_string(), FsKind::Directory);
        fs_map.insert(r"C:\recent\dir".to_string(), FsKind::Directory);
        fs_map.insert(r"C:\Users\demo".to_string(), FsKind::Directory);
        let probe = |p: &Path| -> FsKind {
            fs_map
                .get(&p.to_string_lossy().to_string())
                .copied()
                .unwrap_or(FsKind::Missing)
        };
        let recent = vec![r"C:\missing\old".into(), r"C:\recent\dir".into()];
        let profile = Path::new(r"C:\Users\demo");

        // 1. Valid field wins
        assert_eq!(
            pick_initial_folder_with("C:/field/dir/", &recent, Some(profile), probe),
            Some(PathBuf::from(r"C:\field\dir"))
        );
        // 2. Invalid field falls back to first existing recent folder
        assert_eq!(
            pick_initial_folder_with(r"C:\does\not\exist", &recent, Some(profile), probe),
            Some(PathBuf::from(r"C:\recent\dir"))
        );
        // 3. No valid recent falls back to user profile
        assert_eq!(
            pick_initial_folder_with("", &[r"C:\nope".into()], Some(profile), probe),
            Some(PathBuf::from(r"C:\Users\demo"))
        );
        // 4. Nothing exists -> None
        assert_eq!(
            pick_initial_folder_with("", &[], Some(Path::new(r"C:\no-profile")), probe),
            None
        );
    }
}
