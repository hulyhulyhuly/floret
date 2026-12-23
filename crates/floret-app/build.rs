//! Embeds Floret's static Windows executable icon (`assets/icons/floret.ico`).
//!
//! Windows executables carry a single static `.ico`, so Floret embeds the
//! high-contrast dark-tile Lily of the Valley icon for Explorer and taskbars;
//! runtime UI marks and the system tray switch dynamically between light and
//! dark variants via `theme::sync_theme`.

fn main() {
    #[cfg(windows)]
    embed_windows_icon();
}

#[cfg(windows)]
fn embed_windows_icon() {
    use std::path::PathBuf;

    let manifest_dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let icon_path = manifest_dir
        .join("..")
        .join("..")
        .join("assets")
        .join("icons")
        .join("floret.ico");
    println!("cargo:rerun-if-changed={}", icon_path.display());

    // Only embed when targeting Windows (avoids invoking rc.exe for non-Windows targets).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let icon = icon_path
        .canonicalize()
        .expect("assets/icons/floret.ico must exist");
    // Strip the Windows verbatim prefix (`\\?\`) and use forward slashes so
    // `rc.exe` and `windres` both parse the path cleanly without escaping.
    let icon_str = icon
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .replace('\\', "/");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR"));
    let rc_path = out_dir.join("floret.rc");
    std::fs::write(&rc_path, format!("1 ICON \"{icon_str}\"\n")).expect("write floret.rc");

    let result = embed_resource::compile(&rc_path, embed_resource::NONE);
    if !matches!(result, embed_resource::CompilationResult::Ok) {
        result.manifest_optional().expect("embed Windows icon");
    }
}
