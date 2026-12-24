//! Embeds Floret's static Windows executable icon (`assets/icons/floret.ico`).
//!
//! Windows executables carry a single static `.ico`, so Floret embeds the
//! high-contrast dark-tile Lily of the Valley icon for Explorer and taskbars;
//! runtime UI marks and the system tray switch dynamically between light and
//! dark variants.
//!
//! The icon is cosmetic: failing to embed it warns instead of failing the
//! build.

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The target, not the host: `cfg(windows)` here would describe the latter.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if let Err(reason) = embed_windows_icon() {
        println!("cargo:warning=the executable has no icon: {reason}");
    }
}

fn embed_windows_icon() -> Result<(), String> {
    let env = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .ok_or_else(|| format!("{name} is not set"))
    };
    let icon_path = env("CARGO_MANIFEST_DIR")?.join("../../assets/icons/floret.ico");
    println!("cargo:rerun-if-changed={}", icon_path.display());
    let icon = icon_path
        .canonicalize()
        .map_err(|error| format!("{}: {error}", icon_path.display()))?;

    let rc_path = env("OUT_DIR")?.join("floret.rc");
    // The file is UTF-8, which `rc.exe` would otherwise read in the ANSI code
    // page, mangling a non-ASCII checkout path.
    let script = format!(
        "#pragma code_page(65001)\n1 ICON \"{}\"\n",
        rc_string(&icon)
    );
    std::fs::write(&rc_path, script).map_err(|error| format!("{}: {error}", rc_path.display()))?;

    match embed_resource::compile(&rc_path, embed_resource::NONE) {
        embed_resource::CompilationResult::Ok => Ok(()),
        other => Err(other.to_string()),
    }
}

/// A canonical path as `rc.exe` and `windres` take it inside a string: without
/// the verbatim prefix, and with forward slashes so nothing needs escaping.
fn rc_string(path: &Path) -> String {
    let path = path.to_string_lossy();
    let plain = match path.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned(),
    };
    plain.replace('\\', "/")
}
