//! Embeds Floret's static Windows executable icon (`assets/icons/floret.ico`)
//! and the version information that Explorer and Task Manager show.
//!
//! Windows executables carry a single static `.ico`, so Floret embeds the
//! high-contrast dark-tile Lily of the Valley icon for Explorer and taskbars;
//! runtime UI marks and the system tray switch dynamically between light and
//! dark variants.
//!
//! Both are cosmetic: failing to embed them warns instead of failing the
//! build.

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // The target, not the host: `cfg(windows)` here would describe the latter.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if let Err(reason) = embed_windows_resources() {
        println!("cargo:warning=the executable has no icon and no version information: {reason}");
    }
}

fn embed_windows_resources() -> Result<(), String> {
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
        "#pragma code_page(65001)\n1 ICON \"{}\"\n{}",
        rc_string(&icon),
        version_info()
    );
    std::fs::write(&rc_path, script).map_err(|error| format!("{}: {error}", rc_path.display()))?;

    match embed_resource::compile(&rc_path, embed_resource::NONE) {
        embed_resource::CompilationResult::Ok => Ok(()),
        other => Err(other.to_string()),
    }
}

/// The `VERSIONINFO` resource, from what Cargo knows about the package.
fn version_info() -> String {
    // Four numbers cannot express a pre-release, but the texts below can.
    let numbers = concat!(
        env!("CARGO_PKG_VERSION_MAJOR"),
        ",",
        env!("CARGO_PKG_VERSION_MINOR"),
        ",",
        env!("CARGO_PKG_VERSION_PATCH"),
        ",0"
    );
    let version = env!("CARGO_PKG_VERSION");
    let authors = env!("CARGO_PKG_AUTHORS");
    let license = env!("CARGO_PKG_LICENSE");
    let strings: String = [
        ("CompanyName", authors),
        // Task Manager and "Open with" show this as the program's name, so it
        // is not the package's description.
        ("FileDescription", "Floret"),
        ("FileVersion", version),
        ("InternalName", "floret"),
        (
            "LegalCopyright",
            &format!("Copyright (c) {authors}. {license} License."),
        ),
        ("OriginalFilename", "floret.exe"),
        ("ProductName", "Floret"),
        ("ProductVersion", version),
    ]
    .iter()
    // Inside a string, a quote is written twice.
    .map(|(name, value)| format!("VALUE \"{name}\", \"{}\"\n", value.replace('"', "\"\"")))
    .collect();
    // An application (0x1) for Windows NT (0x40004), with texts in US English
    // (0x0409) and Unicode (0x04B0).
    format!(
        "1 VERSIONINFO\n\
         FILEVERSION {numbers}\n\
         PRODUCTVERSION {numbers}\n\
         FILEOS 0x40004\n\
         FILETYPE 0x1\n\
         BEGIN\n\
         BLOCK \"StringFileInfo\"\nBEGIN\nBLOCK \"040904B0\"\nBEGIN\n{strings}END\nEND\n\
         BLOCK \"VarFileInfo\"\nBEGIN\nVALUE \"Translation\", 0x0409, 0x04B0\nEND\n\
         END\n"
    )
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
