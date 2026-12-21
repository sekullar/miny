//! Zero-dependency Windows `.ico` resource embedding for `ade-app.exe`.
//!
//! Locates `rc.exe` (via `PATH` or installed Windows 10/11 SDK) and compiles a tiny `.rc` file
//! referencing `assets/logo/miny.ico`. Falls back gracefully without failing the build if `rc.exe`
//! is unavailable (runtime `winit` window/taskbar icon still applies regardless).

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let ico_path = manifest_dir.join("..").join("..").join("assets").join("logo").join("miny.ico");
    println!("cargo:rerun-if-changed={}", ico_path.display());
    println!("cargo:rerun-if-changed=build.rs");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if !ico_path.is_file() {
        println!("cargo:warning=miny.ico not found at {}; skipping exe icon embedding", ico_path.display());
        return;
    }
    let Some(rc_bin) = find_rc_exe() else {
        println!("cargo:warning=rc.exe not found; skipping Windows exe icon resource embedding (winit window icon still active)");
        return;
    };

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rc_file = out_dir.join("miny_icon.rc");
    let res_file = out_dir.join("miny_icon.res");

    let canonical_ico = fs::canonicalize(&ico_path).unwrap_or(ico_path);
    // Strip Windows verbatim prefix `\\?\` so rc.exe handles the path cleanly.
    let raw_str = canonical_ico.to_string_lossy();
    let clean_path = raw_str.strip_prefix(r"\\?\").unwrap_or(&raw_str);
    let escaped = clean_path.replace('\\', "\\\\");
    let rc_content = format!("1 ICON \"{escaped}\"\r\n");

    if fs::write(&rc_file, rc_content.as_bytes()).is_err() {
        return;
    }

    let status = Command::new(&rc_bin)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_file)
        .arg(&rc_file)
        .status();

    match status {
        Ok(s) if s.success() && res_file.is_file() => {
            println!("cargo:rustc-link-arg-bin=ade-app={}", res_file.display());
        }
        _ => {
            println!("cargo:warning=rc.exe failed to compile miny_icon.rc; continuing with winit window icon only");
        }
    }
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path) {
            let candidate = dir.join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let Ok(entries) = fs::read_dir(kits_bin) else {
        return None;
    };
    let mut versions: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    for ver in versions.into_iter().rev() {
        let candidate = ver.join("x64").join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
