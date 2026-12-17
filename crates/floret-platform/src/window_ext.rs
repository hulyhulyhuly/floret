//! Native window hints GPUI does not expose directly (desktop layer,
//! taskbar visibility, click-through).
//!
//! The app crate implements [`NativeWindowExt`] for GPUI windows via their
//! raw window handle; this module only defines the contract and what each
//! platform can honor.

use crate::Result;

/// Stacking layer of a note window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WindowLayer {
    #[default]
    Normal,
    AlwaysOnTop,
    /// Pinned beneath normal windows, above the wallpaper (desktop tiles).
    Desktop,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindowHints {
    pub layer: WindowLayer,
    pub skip_taskbar: bool,
    pub click_through: bool,
}

/// Which hints the current platform can apply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowCapabilities {
    pub desktop_layer: bool,
    pub skip_taskbar: bool,
    pub click_through: bool,
}

impl WindowCapabilities {
    /// Conservative static view. On Linux this assumes the worst case
    /// (Wayland without layer-shell); X11 sessions may support more, which a
    /// runtime probe can report later.
    pub const fn current() -> Self {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            Self {
                desktop_layer: true,
                skip_taskbar: true,
                click_through: true,
            }
        }
        #[cfg(target_os = "linux")]
        {
            Self {
                desktop_layer: false,
                skip_taskbar: false,
                click_through: false,
            }
        }
    }

    pub const fn supports(&self, hints: &WindowHints) -> bool {
        (!matches!(hints.layer, WindowLayer::Desktop) || self.desktop_layer)
            && (!hints.skip_taskbar || self.skip_taskbar)
            && (!hints.click_through || self.click_through)
    }
}

pub trait NativeWindowExt {
    /// Applies `hints`, returning [`crate::PlatformError::Unsupported`] for
    /// hints the platform cannot honor.
    fn apply_hints(&mut self, hints: &WindowHints) -> Result<()>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_hints_are_always_supported() {
        assert!(WindowCapabilities::current().supports(&WindowHints::default()));
    }

    #[test]
    fn unsupported_capabilities_reject_hints() {
        let none = WindowCapabilities {
            desktop_layer: false,
            skip_taskbar: false,
            click_through: false,
        };
        let tile = WindowHints {
            layer: WindowLayer::Desktop,
            ..WindowHints::default()
        };
        assert!(!none.supports(&tile));
    }
}
