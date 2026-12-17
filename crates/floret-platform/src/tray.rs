//! System tray (Windows notification area, macOS menu bar, Linux SNI).
//!
//! On Linux the workspace enables tray-icon's `ksni` backend: it speaks the
//! StatusNotifierItem D-Bus protocol on its own worker thread, whereas the
//! default libappindicator backend needs a running GTK main loop, which GPUI
//! does not provide.

use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::Result;

/// Commands exposed through the tray menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TrayCommand {
    NewNote,
    ShowAll,
    HideAll,
    Settings,
    Quit,
}

impl TrayCommand {
    pub const ALL: [Self; 5] = [
        Self::NewNote,
        Self::ShowAll,
        Self::HideAll,
        Self::Settings,
        Self::Quit,
    ];

    /// Stable menu id; namespaced so it cannot collide with other menus that
    /// share muda's process-global event channel.
    pub const fn menu_id(self) -> &'static str {
        match self {
            Self::NewNote => "floret.tray.new_note",
            Self::ShowAll => "floret.tray.show_all",
            Self::HideAll => "floret.tray.hide_all",
            Self::Settings => "floret.tray.settings",
            Self::Quit => "floret.tray.quit",
        }
    }

    pub fn from_menu_id(id: &MenuId) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|command| id == command.menu_id())
    }

    /// Maps a raw muda event to a tray command, ignoring foreign menus.
    pub fn from_menu_event(event: &MenuEvent) -> Option<Self> {
        Self::from_menu_id(event.id())
    }
}

/// One row of the tray menu. Labels come from the app so they can be localized.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayMenuEntry {
    Command { command: TrayCommand, label: String },
    Separator,
}

/// Straight RGBA8 pixels for the tray icon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconImage {
    rgba: Vec<u8>,
    width: u32,
    height: u32,
}

impl IconImage {
    /// Decodes PNG/JPEG/WebP bytes (e.g. from `include_bytes!`).
    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let image = image::load_from_memory(bytes)?.into_rgba8();
        let (width, height) = image.dimensions();
        Ok(Self {
            rgba: image.into_raw(),
            width,
            height,
        })
    }

    pub const fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    fn to_icon(&self) -> Result<Icon> {
        Ok(Icon::from_rgba(self.rgba.clone(), self.width, self.height)?)
    }
}

/// Everything needed to build the tray icon.
#[derive(Debug, Clone)]
pub struct TraySpec {
    pub tooltip: String,
    pub icon: IconImage,
    pub entries: Vec<TrayMenuEntry>,
}

/// Live tray icon. Dropping it removes the icon from the system tray.
///
/// Not `Send`: create it on the main thread once the event loop is running.
pub struct TrayHandle {
    icon: TrayIcon,
    // The tray keeps its own reference on most platforms, but owning the menu
    // makes its lifetime explicit and lets a later change rebuild items.
    _menu: Menu,
}

impl TrayHandle {
    pub fn build(spec: &TraySpec) -> Result<Self> {
        let menu = Menu::new();
        for entry in &spec.entries {
            match entry {
                TrayMenuEntry::Command { command, label } => {
                    menu.append(&MenuItem::with_id(command.menu_id(), label, true, None))?;
                }
                TrayMenuEntry::Separator => menu.append(&PredefinedMenuItem::separator())?,
            }
        }

        let icon = TrayIconBuilder::new()
            .with_tooltip(&spec.tooltip)
            .with_icon(spec.icon.to_icon()?)
            .with_menu(Box::new(menu.clone()))
            .build()?;
        Ok(Self { icon, _menu: menu })
    }

    pub fn set_tooltip(&self, tooltip: &str) -> Result<()> {
        Ok(self.icon.set_tooltip(Some(tooltip))?)
    }

    pub fn set_visible(&self, visible: bool) -> Result<()> {
        Ok(self.icon.set_visible(visible)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_ids_round_trip_and_are_unique() {
        for command in TrayCommand::ALL {
            let id = MenuId::new(command.menu_id());
            assert_eq!(TrayCommand::from_menu_id(&id), Some(command));
        }
        let mut ids: Vec<_> = TrayCommand::ALL.iter().map(|c| c.menu_id()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), TrayCommand::ALL.len());
    }

    #[test]
    fn foreign_menu_ids_are_ignored() {
        assert_eq!(TrayCommand::from_menu_id(&MenuId::new("other.quit")), None);
    }

    #[test]
    fn decodes_png_icons() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(4, 2, image::Rgba([255, 0, 0, 255]))
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .expect("encode");

        let icon = IconImage::decode(&png).expect("decode");
        assert_eq!(icon.size(), (4, 2));
        icon.to_icon().expect("valid tray icon");
    }
}
