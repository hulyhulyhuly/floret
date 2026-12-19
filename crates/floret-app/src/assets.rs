//! Application asset source: gpui-kit's default component icons plus the
//! handful of extra Lucide icons Floret draws.
//!
//! `gpui_kit::assets::Assets` embeds only the ~100 icons components need;
//! `icon_assets!` embeds exactly the extra SVGs listed here (a few KiB) instead
//! of the whole 1,800-icon catalog. Add an icon to the list before using its
//! [`Lucide`] name, or it renders blank.

use std::borrow::Cow;

use gpui_kit::{AssetSource, SharedString};

pub use gpui_kit::assets::IconName as Lucide;

gpui_kit::assets::icon_assets!(
    FloretIcons,
    [
        AppWindow,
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
        Flower2,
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
        NotebookPen,
        OctagonAlert,
        Pencil,
        PencilLine,
        Pin,
        PinOff,
        Quote,
        RotateCcw,
        Save,
        Scale,
        SendToBack,
        SquareCode,
        SquarePen,
        StickyNote,
        Strikethrough,
        Table,
        Tag,
        Trash,
        Upload,
        ZoomIn,
        ZoomOut,
    ]
);

/// The asset source the application registers.
#[derive(Debug, Clone, Copy, Default)]
pub struct FloretAssets;

impl AssetSource for FloretAssets {
    fn load(&self, path: &str) -> gpui_kit::Result<Option<Cow<'static, [u8]>>> {
        if let Some(bytes) = FloretIcons.load(path)? {
            return Ok(Some(bytes));
        }
        gpui_kit::assets::Assets.load(path)
    }

    fn list(&self, path: &str) -> gpui_kit::Result<Vec<SharedString>> {
        let mut paths = gpui_kit::assets::Assets.list(path)?;
        paths.extend(FloretIcons.list(path)?);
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
            Lucide::Flower2,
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
            Lucide::ZoomIn,
            Lucide::ZoomOut,
            // Component icons Floret relies on through the fallback.
            Lucide::Close,
            Lucide::Check,
            Lucide::ChevronUp,
            Lucide::ChevronDown,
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
    }
}
