//! Application asset source: gpui-kit's default component icons plus the
//! handful of extra Lucide icons Floret draws.
//!
//! `gpui_kit::assets::Assets` embeds only the ~100 icons components need;
//! `icon_assets!` embeds exactly the extra SVGs listed here (a few KiB) instead
//! of the whole 1,800-icon catalog. Add an icon to the list before using its
//! [`Lucide`] name, or it renders blank.

use std::borrow::Cow;
use std::sync::{Arc, OnceLock};

use gpui_kit::{AssetSource, SharedString};

pub use gpui_kit::assets::IconName as Lucide;

gpui_kit::assets::icon_assets!(
    FloretIcons,
    [
        AppWindow,
        Blocks,
        Bold,
        BookOpenText,
        BringToFront,
        Clipboard,
        ClipboardPaste,
        Code,
        Columns2,
        Command,
        Download,
        Eraser,
        FilePlus,
        FolderInput,
        FolderPlus,
        Heading,
        Image,
        ImagePlus,
        Italic,
        Keyboard,
        Lightbulb,
        Link,
        List,
        ListOrdered,
        ListTodo,
        MessageSquareWarning,
        Monitor,
        MoveHorizontal,
        MoveLeft,
        MoveRight,
        NotebookPen,
        OctagonAlert,
        Pencil,
        PencilLine,
        Pin,
        PinOff,
        Quote,
        RotateCcw,
        RotateCcwClock,
        Save,
        Scale,
        SendToBack,
        SquareCode,
        SquarePen,
        StickyNote,
        Strikethrough,
        Table,
        Trash,
        Upload,
        ZoomIn,
        ZoomOut,
    ]
);

pub const BRAND_ICON_DARK_PATH: &str = "icons/floret-dark.png";
pub const BRAND_ICON_LIGHT_PATH: &str = "icons/floret-light.png";
pub const BRAND_MARK_DARK_PATH: &str = "icons/floret-mark-dark.png";
pub const BRAND_MARK_LIGHT_PATH: &str = "icons/floret-mark-light.png";

const BRAND_ICON_DARK_BYTES: &[u8] = include_bytes!("../../../assets/icons/floret-dark.png");
const BRAND_ICON_LIGHT_BYTES: &[u8] = include_bytes!("../../../assets/icons/floret-light.png");
const BRAND_MARK_DARK_BYTES: &[u8] = include_bytes!("../../../assets/icons/floret-mark-dark.png");
const BRAND_MARK_LIGHT_BYTES: &[u8] = include_bytes!("../../../assets/icons/floret-mark-light.png");

/// Embedded full squircle app-icon PNG bytes (used for macOS Dock icon sync).
pub fn brand_icon_bytes(is_dark: bool) -> &'static [u8] {
    if is_dark {
        BRAND_ICON_DARK_BYTES
    } else {
        BRAND_ICON_LIGHT_BYTES
    }
}

/// Decoded RGBA window icon for X11 (`WindowOptions::icon`), cached per theme.
pub fn brand_window_icon(is_dark: bool) -> Option<Arc<image::RgbaImage>> {
    static DARK: OnceLock<Option<Arc<image::RgbaImage>>> = OnceLock::new();
    static LIGHT: OnceLock<Option<Arc<image::RgbaImage>>> = OnceLock::new();
    let slot = if is_dark { &DARK } else { &LIGHT };
    slot.get_or_init(|| {
        image::load_from_memory(brand_icon_bytes(is_dark))
            .inspect_err(|error| tracing::warn!(%error, is_dark, "failed to decode window icon"))
            .ok()
            .map(|img| Arc::new(img.into_rgba8()))
    })
    .clone()
}

/// Embedded transparent Lily of the Valley mark PNG bytes for the tray icon.
pub fn brand_mark_bytes(is_dark: bool) -> &'static [u8] {
    if is_dark {
        BRAND_MARK_DARK_BYTES
    } else {
        BRAND_MARK_LIGHT_BYTES
    }
}

fn load_brand_asset(path: &str) -> Option<&'static [u8]> {
    match path {
        BRAND_ICON_DARK_PATH => Some(BRAND_ICON_DARK_BYTES),
        BRAND_ICON_LIGHT_PATH => Some(BRAND_ICON_LIGHT_BYTES),
        BRAND_MARK_DARK_PATH => Some(BRAND_MARK_DARK_BYTES),
        BRAND_MARK_LIGHT_PATH => Some(BRAND_MARK_LIGHT_BYTES),
        _ => None,
    }
}

/// The asset source the application registers.
#[derive(Debug, Clone, Copy, Default)]
pub struct FloretAssets;

impl AssetSource for FloretAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = load_brand_asset(path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        if let Some(bytes) = FloretIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(FloretIcons.list(path)?);
        for brand in [
            BRAND_ICON_DARK_PATH,
            BRAND_ICON_LIGHT_PATH,
            BRAND_MARK_DARK_PATH,
            BRAND_MARK_LIGHT_PATH,
        ] {
            if brand.starts_with(path) {
                paths.push(SharedString::from(brand));
            }
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extra_icons_and_component_icons_both_load() {
        for icon in [
            Lucide::Pin,
            Lucide::ListTodo,
            Lucide::Trash,
            // Tile, quick-note, settings and about windows.
            Lucide::AppWindow,
            Lucide::BringToFront,
            Lucide::SendToBack,
            Lucide::Keyboard,
            Lucide::FolderInput,
            Lucide::Eraser,
            Lucide::RotateCcw,
            Lucide::Scale,
            Lucide::PencilLine,
            Lucide::Command,
            Lucide::Monitor,
            Lucide::MoveHorizontal,
            Lucide::MoveLeft,
            Lucide::MoveRight,
            Lucide::ZoomIn,
            Lucide::ZoomOut,
            // Component icons Floret relies on through the fallback.
            Lucide::Close,
            Lucide::Check,
            Lucide::ChevronUp,
            Lucide::ChevronDown,
            Lucide::Folder,
            Lucide::FolderOpen,
            Lucide::HardDrive,
            Lucide::Info,
            Lucide::Moon,
            Lucide::Palette,
            Lucide::PanelLeft,
            Lucide::Settings,
            Lucide::Settings2,
            Lucide::Sun,
            Lucide::Github,
            Lucide::Heart,
        ] {
            let path = icon.path();
            let bytes = FloretAssets.load(&path).expect("load").expect("embedded");
            assert!(!bytes.is_empty(), "{path}");
        }
        // A default component icon still resolves through the fallback.
        assert!(
            FloretAssets
                .load("icons/search.svg")
                .expect("load")
                .is_some()
        );
        // Embedded Lily of the Valley brand icons resolve cleanly.
        for path in [
            BRAND_ICON_DARK_PATH,
            BRAND_ICON_LIGHT_PATH,
            BRAND_MARK_DARK_PATH,
            BRAND_MARK_LIGHT_PATH,
        ] {
            let bytes = FloretAssets.load(path).expect("load").expect("embedded");
            assert!(!bytes.is_empty(), "{path}");
        }
        let dark_win = brand_window_icon(true).expect("decode dark window icon");
        let light_win = brand_window_icon(false).expect("decode light window icon");
        assert_eq!(dark_win.dimensions(), (256, 256));
        assert_eq!(light_win.dimensions(), (256, 256));
        assert_ne!(dark_win, light_win);
    }
}
