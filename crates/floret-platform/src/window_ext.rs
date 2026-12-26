//! Native window hints GPUI does not expose directly (desktop layer,
//! taskbar visibility, click-through), and which window is under the pointer
//! while it is dragged from one to another ([`window_at`]).
//!
//! [`NativeWindowExt`] is implemented for every [`HasWindowHandle`] type, which
//! includes GPUI's `Window`, so the app calls `window.apply_hints(&hints)`
//! without touching raw handles. Call it on the main thread: AppKit requires
//! it, and Win32 window styles belong to the window's owning thread.
//!
//! On Windows the calls make the system send the window synchronous messages
//! (`WM_SHOWWINDOW`, `WM_WINDOWPOSCHANGED`, …). GPUI handles those by
//! borrowing its app state, which fails while an update is running and drops
//! frames and input. From GPUI code, take the handle with [`raw_handle`]
//! inside an update and apply the hints with [`apply_hints_to_raw_handle`]
//! once that update has returned.

use raw_window_handle::HasWindowHandle;
pub use raw_window_handle::RawWindowHandle;

#[cfg(target_os = "linux")]
use crate::PlatformError;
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

/// Which hints the current platform can apply, and what it can tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowCapabilities {
    pub always_on_top: bool,
    pub desktop_layer: bool,
    pub skip_taskbar: bool,
    pub click_through: bool,
    /// Whether [`window_at`] finds windows.
    pub window_at: bool,
    /// Whether [`crate::placement`] finds and moves windows.
    pub placement: bool,
}

impl WindowCapabilities {
    /// Conservative static view. On Linux this assumes the worst case
    /// (Wayland without layer-shell); X11 sessions may support more, which a
    /// runtime probe can report later.
    pub const fn current() -> Self {
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        {
            Self {
                always_on_top: true,
                desktop_layer: true,
                skip_taskbar: true,
                click_through: true,
                window_at: true,
                placement: true,
            }
        }
        #[cfg(target_os = "linux")]
        {
            Self {
                always_on_top: false,
                desktop_layer: false,
                skip_taskbar: false,
                click_through: false,
                window_at: false,
                placement: false,
            }
        }
    }

    pub const fn supports(&self, hints: &WindowHints) -> bool {
        let layer = match hints.layer {
            WindowLayer::Normal => true,
            WindowLayer::AlwaysOnTop => self.always_on_top,
            WindowLayer::Desktop => self.desktop_layer,
        };
        layer
            && (!hints.skip_taskbar || self.skip_taskbar)
            && (!hints.click_through || self.click_through)
    }
}

pub trait NativeWindowExt {
    /// Applies `hints`, returning [`crate::PlatformError::Unsupported`] for
    /// hints the platform cannot honor.
    fn apply_hints(&mut self, hints: &WindowHints) -> Result<()>;
}

impl<W: HasWindowHandle + ?Sized> NativeWindowExt for W {
    fn apply_hints(&mut self, hints: &WindowHints) -> Result<()> {
        apply_hints_to_window(&*self, hints)
    }
}

/// Applies `hints` to a window that can lend out its handle (e.g. a GPUI
/// `Window`). The borrow guarantees the handle stays valid for the call.
pub fn apply_hints_to_window<W: HasWindowHandle + ?Sized>(
    window: &W,
    hints: &WindowHints,
) -> Result<()> {
    let handle = window.window_handle()?;
    // SAFETY: a `WindowHandle` borrowed from `window` refers to a live window
    // for as long as the borrow lasts, which spans this call.
    unsafe { apply_hints_to_raw_handle(handle.as_raw(), hints) }
}

/// The raw handle behind `window`, for [`apply_hints_to_raw_handle`] once
/// the borrow of `window` has ended.
pub fn raw_handle<W: HasWindowHandle + ?Sized>(window: &W) -> Result<RawWindowHandle> {
    Ok(window.window_handle()?.as_raw())
}

/// Applies `hints` to the window behind a raw handle.
///
/// The hints describe the complete desired state, so applying
/// `WindowHints::default()` undoes earlier hints.
///
/// - Windows: layer via `SetWindowPos` (`HWND_TOPMOST` / `HWND_NOTOPMOST` /
///   `HWND_BOTTOM`), taskbar via `WS_EX_TOOLWINDOW`/`WS_EX_APPWINDOW`,
///   click-through via `WS_EX_TRANSPARENT | WS_EX_LAYERED`. `HWND_BOTTOM` is
///   a one-shot placement: activating the window raises it again, so re-apply
///   the hints when a desktop tile loses focus.
/// - macOS: window level (normal, floating, or just above the desktop icons
///   so tiles stay clickable), `ignoresMouseEvents`, and collection behavior
///   (desktop tiles join all Spaces; skipped windows leave the window cycle
///   and the Window menu).
/// - Linux: only the default hints are accepted; everything else is
///   [`crate::PlatformError::Unsupported`] (see [`WindowCapabilities`]).
///
/// # Safety
///
/// `handle` must refer to a live window for the duration of the call; on
/// macOS its `ns_view` must point to a valid `NSView`. Prefer
/// [`apply_hints_to_window`], which upholds this through a borrow.
pub unsafe fn apply_hints_to_raw_handle(
    handle: RawWindowHandle,
    hints: &WindowHints,
) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        win32::apply(handle, hints)
    }
    #[cfg(target_os = "macos")]
    {
        // SAFETY: forwarded from this function's own contract.
        unsafe { appkit::apply(handle, hints) }
    }
    #[cfg(target_os = "linux")]
    {
        // Nothing is applied, so the handle is never inspected.
        let _ = handle;
        if hints.click_through {
            return Err(PlatformError::unsupported("click-through windows"));
        }
        if hints.skip_taskbar {
            return Err(PlatformError::unsupported(
                "hiding windows from the taskbar",
            ));
        }
        match hints.layer {
            WindowLayer::Normal => Ok(()),
            WindowLayer::AlwaysOnTop => Err(PlatformError::unsupported("always-on-top layer")),
            WindowLayer::Desktop => Err(PlatformError::unsupported("desktop layer")),
        }
    }
}

/// Which of `windows` the pointer is over, if it is over any: another window,
/// also of another program, may be in front of it there.
///
/// `position` is the pointer as GPUI reports it to the window behind `source`,
/// in logical pixels from the top left of its content, with `scale_factor`
/// physical ones each. While a button is held, that window hears of the pointer
/// wherever on the screen it goes.
///
/// Like [`apply_hints_to_raw_handle`], this must not run inside a GPUI update:
/// Windows asks the windows of this thread whether they are hit.
///
/// Fails with [`crate::PlatformError::Unsupported`] on Linux, where Wayland tells
/// no program about the windows of the others.
///
/// # Safety
///
/// All handles must refer to live windows for the duration of the call; on
/// macOS their `ns_view`s must point to valid `NSView`s.
pub unsafe fn window_at(
    source: RawWindowHandle,
    position: (f32, f32),
    scale_factor: f32,
    windows: &[RawWindowHandle],
) -> Result<Option<usize>> {
    #[cfg(target_os = "windows")]
    {
        win32::window_at(source, position, scale_factor, windows)
    }
    #[cfg(target_os = "macos")]
    {
        // Points on macOS are logical pixels already.
        let _ = scale_factor;
        // SAFETY: forwarded from this function's own contract.
        unsafe { appkit::window_at(source, position, windows) }
    }
    #[cfg(target_os = "linux")]
    {
        let _ = (source, position, scale_factor, windows);
        Err(PlatformError::unsupported(
            "looking up the window under the pointer",
        ))
    }
}

#[cfg(target_os = "windows")]
pub(crate) mod win32 {
    use std::io;
    use std::time::Duration;

    use raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::Foundation::{HWND, POINT, SetLastError};
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GA_ROOT, GWL_EXSTYLE, GetAncestor, HWND_BOTTOM, HWND_NOTOPMOST, HWND_TOPMOST,
        IsWindowVisible, LWA_ALPHA, SW_HIDE, SW_SHOWNA, SWP_FRAMECHANGED, SWP_NOACTIVATE,
        SWP_NOMOVE, SWP_NOSIZE, SetLayeredWindowAttributes, SetWindowPos, ShowWindow,
        WINDOW_EX_STYLE, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_EX_TRANSPARENT, WindowFromPoint,
    };
    #[cfg(any(
        target_arch = "aarch64",
        target_arch = "arm64ec",
        target_arch = "x86_64"
    ))]
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongPtrW as get_window_long, SetWindowLongPtrW as set_window_long,
    };
    #[cfg(not(any(
        target_arch = "aarch64",
        target_arch = "arm64ec",
        target_arch = "x86_64"
    )))]
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowLongW as get_window_long, SetWindowLongW as set_window_long,
    };

    use super::{WindowHints, WindowLayer};
    use crate::{PlatformError, Result};

    pub(crate) fn hwnd(handle: RawWindowHandle) -> Result<HWND> {
        match handle {
            RawWindowHandle::Win32(handle) => Ok(handle.hwnd.get() as HWND),
            _ => Err(PlatformError::InvalidWindowHandle(
                "expected a Win32 window handle",
            )),
        }
    }

    pub(super) fn window_at(
        source: RawWindowHandle,
        (x, y): (f32, f32),
        scale_factor: f32,
        windows: &[RawWindowHandle],
    ) -> Result<Option<usize>> {
        let mut point = POINT {
            x: (x * scale_factor).round() as i32,
            y: (y * scale_factor).round() as i32,
        };
        // SAFETY: plain call on a window handle; `point` outlives it.
        if unsafe { ClientToScreen(hwnd(source)?, &mut point) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        // SAFETY: read-only queries; both return null if there is no window.
        let hit = unsafe { GetAncestor(WindowFromPoint(point), GA_ROOT) };
        for (index, window) in windows.iter().enumerate() {
            if hwnd(*window)? == hit {
                return Ok(Some(index));
            }
        }
        Ok(None)
    }

    pub(super) fn apply(handle: RawWindowHandle, hints: &WindowHints) -> Result<()> {
        let hwnd = hwnd(handle)?;
        let current = read_ex_style(hwnd)?;
        let desired = desired_ex_style(current, hints);
        let mut flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        let mut reshow = false;
        if desired != current {
            // The shell re-evaluates taskbar membership only when a window is
            // shown, so (as Microsoft documents) hide it around the change.
            let taskbar_changed = (desired ^ current) & (WS_EX_TOOLWINDOW | WS_EX_APPWINDOW) != 0;
            // SAFETY: read-only query; an invalid handle just yields FALSE.
            reshow = taskbar_changed && unsafe { IsWindowVisible(hwnd) } != 0;
            if reshow {
                // SAFETY: as above; the previous visibility is not needed.
                unsafe { ShowWindow(hwnd, SW_HIDE) };
            }
            let written = write_ex_style(hwnd, desired).and_then(|()| {
                if desired & WS_EX_LAYERED != 0 && current & WS_EX_LAYERED == 0 {
                    // A freshly layered window stays invisible until its
                    // attributes are set; full opacity keeps it unchanged.
                    // SAFETY: plain call on a window handle.
                    if unsafe { SetLayeredWindowAttributes(hwnd, 0, u8::MAX, LWA_ALPHA) } == 0 {
                        return Err(io::Error::last_os_error().into());
                    }
                }
                Ok(())
            });
            if let Err(err) = written {
                restore_visibility(hwnd, reshow);
                return Err(err);
            }
            flags |= SWP_FRAMECHANGED;
        }

        let result = apply_layer(hwnd, hints.layer, flags);
        restore_visibility(hwnd, reshow);
        result
    }

    /// Pauses before each further attempt at a topmost change that did not
    /// take. Short and few, because this runs on the UI thread: 30 ms in total.
    const LAYER_RETRY_DELAYS: [Duration; 5] = [
        Duration::ZERO,
        Duration::from_millis(2),
        Duration::from_millis(4),
        Duration::from_millis(8),
        Duration::from_millis(16),
    ];

    /// Moves the window to `layer` and checks that it arrived.
    ///
    /// `SetWindowPos` can report success and still leave `WS_EX_TOPMOST`
    /// unchanged (observed on Windows 11): when another window, of this or any
    /// other process, changes the z-order at the same moment, and for a window
    /// that was never z-ordered before. Waiting alone does not help; asking
    /// again, passing through `HWND_NOTOPMOST`, does.
    fn apply_layer(hwnd: HWND, layer: WindowLayer, flags: u32) -> Result<()> {
        let insert_after = match layer {
            WindowLayer::Normal => HWND_NOTOPMOST,
            WindowLayer::AlwaysOnTop => HWND_TOPMOST,
            WindowLayer::Desktop => HWND_BOTTOM,
        };
        let want_topmost = layer == WindowLayer::AlwaysOnTop;
        set_window_pos(hwnd, insert_after, flags)?;
        if is_topmost(hwnd)? == want_topmost {
            return Ok(());
        }

        let base = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        for delay in LAYER_RETRY_DELAYS {
            std::thread::sleep(delay);
            if want_topmost {
                set_window_pos(hwnd, HWND_NOTOPMOST, base)?;
            }
            set_window_pos(hwnd, insert_after, base)?;
            if is_topmost(hwnd)? == want_topmost {
                return Ok(());
            }
        }
        // SAFETY: read-only query; an invalid handle just yields FALSE.
        let visible = unsafe { IsWindowVisible(hwnd) } != 0;
        Err(io::Error::other(format!(
            "the window manager did not apply the {layer:?} layer after {} attempts \
             (extended style {:#010x}, visible: {visible})",
            LAYER_RETRY_DELAYS.len() + 1,
            read_ex_style(hwnd)?,
        ))
        .into())
    }

    fn set_window_pos(hwnd: HWND, insert_after: HWND, flags: u32) -> Result<()> {
        // SAFETY: plain call on a window handle; position and size are
        // ignored because callers always pass SWP_NOMOVE | SWP_NOSIZE.
        if unsafe { SetWindowPos(hwnd, insert_after, 0, 0, 0, 0, flags) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    }

    fn is_topmost(hwnd: HWND) -> Result<bool> {
        Ok(read_ex_style(hwnd)? & WS_EX_TOPMOST != 0)
    }

    fn restore_visibility(hwnd: HWND, reshow: bool) {
        if reshow {
            // SAFETY: plain call on a window handle; SW_SHOWNA does not steal focus.
            unsafe { ShowWindow(hwnd, SW_SHOWNA) };
        }
    }

    /// The extended style implementing `hints`, preserving unrelated bits.
    pub(super) const fn desired_ex_style(
        current: WINDOW_EX_STYLE,
        hints: &WindowHints,
    ) -> WINDOW_EX_STYLE {
        let mut style = current;
        if hints.skip_taskbar {
            style = (style | WS_EX_TOOLWINDOW) & !WS_EX_APPWINDOW;
        } else {
            style = (style | WS_EX_APPWINDOW) & !WS_EX_TOOLWINDOW;
        }
        if hints.click_through {
            style |= WS_EX_LAYERED | WS_EX_TRANSPARENT;
        } else {
            // WS_EX_LAYERED stays: the renderer may depend on it, and a fully
            // opaque layered window behaves like a regular one.
            style &= !WS_EX_TRANSPARENT;
        }
        style
    }

    pub(super) fn read_ex_style(hwnd: HWND) -> Result<WINDOW_EX_STYLE> {
        // A zero return is ambiguous, so clear the error slot to tell a
        // genuine zero style from a failure.
        // SAFETY: plain thread-local error slot write.
        unsafe { SetLastError(0) };
        // SAFETY: plain call on a window handle.
        let style = unsafe { get_window_long(hwnd, GWL_EXSTYLE) };
        if style == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(0) {
                return Err(err.into());
            }
        }
        // Extended styles occupy the low 32 bits.
        Ok(style as WINDOW_EX_STYLE)
    }

    fn write_ex_style(hwnd: HWND, style: WINDOW_EX_STYLE) -> Result<()> {
        // SAFETY: as in `read_ex_style`.
        unsafe { SetLastError(0) };
        // SAFETY: GWL_EXSTYLE takes a plain integer, no pointer.
        let previous = unsafe { set_window_long(hwnd, GWL_EXSTYLE, style as _) };
        if previous == 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(0) {
                return Err(err.into());
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
pub(crate) mod appkit {
    use objc2::MainThreadMarker;
    use objc2::rc::Retained;
    use objc2_app_kit::{NSView, NSWindow, NSWindowCollectionBehavior, NSWindowLevel};
    use objc2_foundation::NSPoint;
    use raw_window_handle::RawWindowHandle;

    use super::{WindowHints, WindowLayer};
    use crate::{PlatformError, Result};

    /// `NSNormalWindowLevel`.
    const NORMAL_LEVEL: NSWindowLevel = 0;
    /// `NSFloatingWindowLevel`.
    const FLOATING_LEVEL: NSWindowLevel = 3;
    /// `kCGDesktopIconWindowLevel` per CGWindowLevel.h: `kCGBaseWindowLevel`
    /// (`INT32_MIN`) + 5 reserved levels + 20 (desktop) + 20 (desktop icons).
    const DESKTOP_ICON_LEVEL: NSWindowLevel = i32::MIN as NSWindowLevel + 45;
    /// Directly above Finder's desktop icons and below every regular window:
    /// tiles sit on the desktop yet still receive clicks, which Finder's
    /// icon layer would swallow at `kCGDesktopWindowLevel`.
    const DESKTOP_TILE_LEVEL: NSWindowLevel = DESKTOP_ICON_LEVEL + 1;

    // Checked at compile time: kCGDesktopWindowLevel is -2147483623 in
    // CGWindowLevel.h, and the levels must stack in the documented order.
    const _: () = {
        assert!(DESKTOP_ICON_LEVEL == -2_147_483_623 + 20);
        assert!(DESKTOP_ICON_LEVEL < DESKTOP_TILE_LEVEL);
        assert!(DESKTOP_TILE_LEVEL < NORMAL_LEVEL);
        assert!(NORMAL_LEVEL < FLOATING_LEVEL);
    };

    pub(crate) fn main_thread() -> Result<MainThreadMarker> {
        MainThreadMarker::new().ok_or(PlatformError::InvalidWindowHandle(
            "AppKit windows can only be used on the main thread",
        ))
    }

    /// # Safety
    ///
    /// For an AppKit handle, `ns_view` must point to a live `NSView`.
    pub(crate) unsafe fn window_of(
        handle: RawWindowHandle,
        _main_thread: MainThreadMarker,
    ) -> Result<Retained<NSWindow>> {
        let RawWindowHandle::AppKit(handle) = handle else {
            return Err(PlatformError::InvalidWindowHandle(
                "expected an AppKit window handle",
            ));
        };
        // SAFETY: the caller guarantees `ns_view` points to a live NSView, and
        // we are on the main thread, where AppKit objects may be used.
        let view: &NSView = unsafe { handle.ns_view.cast::<NSView>().as_ref() };
        view.window().ok_or(PlatformError::InvalidWindowHandle(
            "the view is not attached to a window",
        ))
    }

    /// # Safety
    ///
    /// For AppKit handles, `ns_view` must point to a live `NSView`.
    pub(super) unsafe fn window_at(
        source: RawWindowHandle,
        (x, y): (f32, f32),
        windows: &[RawWindowHandle],
    ) -> Result<Option<usize>> {
        let main_thread = main_thread()?;
        // SAFETY: forwarded from this function's own contract.
        let source = unsafe { window_of(source, main_thread) }?;
        // AppKit counts from the bottom.
        let height = source
            .contentView()
            .map_or(0., |content| content.frame().size.height);
        let point = source.convertPointToScreen(NSPoint::new(f64::from(x), height - f64::from(y)));
        let hit = NSWindow::windowNumberAtPoint_belowWindowWithWindowNumber(point, 0, main_thread);
        for (index, window) in windows.iter().enumerate() {
            // SAFETY: as above.
            if unsafe { window_of(*window, main_thread) }?.windowNumber() == hit {
                return Ok(Some(index));
            }
        }
        Ok(None)
    }

    /// # Safety
    ///
    /// For an AppKit handle, `ns_view` must point to a live `NSView`.
    pub(super) unsafe fn apply(handle: RawWindowHandle, hints: &WindowHints) -> Result<()> {
        // SAFETY: forwarded from this function's own contract.
        let window = unsafe { window_of(handle, main_thread()?) }?;

        window.setLevel(match hints.layer {
            WindowLayer::Normal => NORMAL_LEVEL,
            WindowLayer::AlwaysOnTop => FLOATING_LEVEL,
            WindowLayer::Desktop => DESKTOP_TILE_LEVEL,
        });

        // Only touch the flag on change: explicitly setting `false` also turns
        // off AppKit's default click-through for fully transparent pixels.
        if window.ignoresMouseEvents() != hints.click_through {
            window.setIgnoresMouseEvents(hints.click_through);
        }

        let desktop = hints.layer == WindowLayer::Desktop;
        let mut behavior = window.collectionBehavior();
        // Desktop tiles belong to the desktop itself: present on every Space
        // and left in place by Mission Control.
        behavior.set(NSWindowCollectionBehavior::CanJoinAllSpaces, desktop);
        behavior.set(NSWindowCollectionBehavior::Stationary, desktop);
        // macOS has no per-window Dock entry; the closest equivalent of
        // "skip taskbar" is leaving the Cmd-` cycle and the Window menu.
        behavior.set(NSWindowCollectionBehavior::IgnoresCycle, hints.skip_taskbar);
        window.setCollectionBehavior(behavior);
        window.setExcludedFromWindowsMenu(hints.skip_taskbar);
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn off_main_thread_calls_are_rejected_before_touching_the_handle() {
            // libtest normally runs tests on worker threads; should this one
            // land on the main thread, the dangling pointer below would be
            // dereferenced, so bail out instead.
            if MainThreadMarker::new().is_some() {
                return;
            }
            let view = std::ptr::NonNull::<std::ffi::c_void>::dangling();
            let handle = RawWindowHandle::AppKit(raw_window_handle::AppKitWindowHandle::new(view));
            // SAFETY: rejected before `ns_view` is read (asserted below).
            let result = unsafe { apply(handle, &WindowHints::default()) };
            assert!(matches!(result, Err(PlatformError::InvalidWindowHandle(_))));
        }
    }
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
            always_on_top: false,
            desktop_layer: false,
            skip_taskbar: false,
            click_through: false,
            window_at: false,
            placement: false,
        };
        for hints in [
            WindowHints {
                layer: WindowLayer::Desktop,
                ..WindowHints::default()
            },
            WindowHints {
                layer: WindowLayer::AlwaysOnTop,
                ..WindowHints::default()
            },
            WindowHints {
                skip_taskbar: true,
                ..WindowHints::default()
            },
            WindowHints {
                click_through: true,
                ..WindowHints::default()
            },
        ] {
            assert!(!none.supports(&hints), "{hints:?}");
        }
    }

    #[test]
    fn mismatched_handle_kinds_are_rejected_or_ignored() {
        let foreign = if cfg!(target_os = "windows") {
            RawWindowHandle::Xlib(raw_window_handle::XlibWindowHandle::new(1))
        } else {
            RawWindowHandle::Win32(raw_window_handle::Win32WindowHandle::new(
                std::num::NonZeroIsize::new(1).expect("non-zero"),
            ))
        };
        // SAFETY: a foreign handle kind is rejected (or, on Linux, ignored)
        // before it could be used.
        let result = unsafe { apply_hints_to_raw_handle(foreign, &WindowHints::default()) };
        // SAFETY: as above.
        let found = unsafe { window_at(foreign, (0., 0.), 1., &[foreign]) };
        if cfg!(target_os = "linux") {
            result.expect("Linux accepts default hints for any handle");
            assert!(matches!(
                found,
                Err(crate::PlatformError::Unsupported { .. })
            ));
        } else {
            assert!(matches!(
                result,
                Err(crate::PlatformError::InvalidWindowHandle(_))
            ));
            assert!(matches!(
                found,
                Err(crate::PlatformError::InvalidWindowHandle(_))
            ));
        }
        assert_eq!(
            WindowCapabilities::current().window_at,
            !cfg!(target_os = "linux")
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_rejects_every_non_default_hint() {
        let handle = RawWindowHandle::Xlib(raw_window_handle::XlibWindowHandle::new(1));
        for hints in [
            WindowHints {
                layer: WindowLayer::AlwaysOnTop,
                ..WindowHints::default()
            },
            WindowHints {
                layer: WindowLayer::Desktop,
                ..WindowHints::default()
            },
            WindowHints {
                skip_taskbar: true,
                ..WindowHints::default()
            },
            WindowHints {
                click_through: true,
                ..WindowHints::default()
            },
        ] {
            // SAFETY: the Linux path never dereferences the handle.
            let result = unsafe { apply_hints_to_raw_handle(handle, &hints) };
            assert!(
                matches!(result, Err(crate::PlatformError::Unsupported { .. })),
                "{hints:?}"
            );
            assert!(!WindowCapabilities::current().supports(&hints));
        }
    }

    #[cfg(target_os = "windows")]
    mod win32 {
        use std::num::NonZeroIsize;
        use std::ptr;
        use std::sync::{Mutex, MutexGuard, PoisonError};

        use raw_window_handle::{HandleError, Win32WindowHandle, WindowHandle};
        use windows_sys::Win32::Foundation::HWND;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_TOOLWINDOW,
            WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
        };

        use super::super::win32::{desired_ex_style, read_ex_style};
        use super::*;
        use crate::win32::to_wide;

        /// Windows that change the z-order at the same moment disturb each
        /// other (see `apply_layer`), so the tests owning one take turns.
        static WINDOW_TESTS: Mutex<()> = Mutex::new(());

        /// A hidden, never-shown popup owned by the test thread.
        struct TestWindow(HWND, #[allow(dead_code)] MutexGuard<'static, ()>);

        impl TestWindow {
            fn new() -> Self {
                // A test that failed while holding the lock must not fail the rest.
                let turn = WINDOW_TESTS.lock().unwrap_or_else(PoisonError::into_inner);
                let class = to_wide("STATIC");
                // SAFETY: the system "STATIC" class needs no registration or
                // instance handle; every other argument is a plain value.
                let hwnd = unsafe {
                    CreateWindowExW(
                        0,
                        class.as_ptr(),
                        ptr::null(),
                        WS_POPUP,
                        0,
                        0,
                        32,
                        32,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        ptr::null_mut(),
                        ptr::null(),
                    )
                };
                assert!(!hwnd.is_null(), "{}", std::io::Error::last_os_error());
                Self(hwnd, turn)
            }

            fn ex_style(&self) -> u32 {
                read_ex_style(self.0).expect("read style")
            }
        }

        impl Drop for TestWindow {
            fn drop(&mut self) {
                // SAFETY: destroys the window this test created, once.
                unsafe { DestroyWindow(self.0) };
            }
        }

        impl HasWindowHandle for TestWindow {
            fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
                let hwnd = NonZeroIsize::new(self.0 as isize).ok_or(HandleError::Unavailable)?;
                let raw = RawWindowHandle::Win32(Win32WindowHandle::new(hwnd));
                // SAFETY: the window lives until `self` is dropped, which the
                // returned borrow cannot outlive.
                Ok(unsafe { WindowHandle::borrow_raw(raw) })
            }
        }

        #[test]
        fn style_computation_preserves_unrelated_bits() {
            const UNRELATED: u32 = 0x0001_0000; // WS_EX_CONTROLPARENT
            let skip = WindowHints {
                skip_taskbar: true,
                click_through: true,
                ..WindowHints::default()
            };
            let style = desired_ex_style(UNRELATED | WS_EX_APPWINDOW, &skip);
            assert_eq!(
                style,
                UNRELATED | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT
            );

            let restored = desired_ex_style(style, &WindowHints::default());
            assert_eq!(restored, UNRELATED | WS_EX_APPWINDOW | WS_EX_LAYERED);
        }

        #[test]
        fn layers_toggle_topmost() {
            let mut window = TestWindow::new();
            window
                .apply_hints(&WindowHints {
                    layer: WindowLayer::AlwaysOnTop,
                    ..WindowHints::default()
                })
                .expect("always on top");
            assert_ne!(window.ex_style() & WS_EX_TOPMOST, 0);

            window
                .apply_hints(&WindowHints {
                    layer: WindowLayer::Desktop,
                    ..WindowHints::default()
                })
                .expect("desktop");
            assert_eq!(
                window.ex_style() & WS_EX_TOPMOST,
                0,
                "HWND_BOTTOM drops topmost"
            );

            window
                .apply_hints(&WindowHints {
                    layer: WindowLayer::AlwaysOnTop,
                    ..WindowHints::default()
                })
                .expect("always on top again");
            window.apply_hints(&WindowHints::default()).expect("normal");
            assert_eq!(window.ex_style() & WS_EX_TOPMOST, 0);
        }

        #[test]
        fn taskbar_and_click_through_styles_round_trip() {
            let window = TestWindow::new();
            let hints = WindowHints {
                layer: WindowLayer::Normal,
                skip_taskbar: true,
                click_through: true,
            };
            apply_hints_to_window(&window, &hints).expect("apply");
            let style = window.ex_style();
            assert_ne!(style & WS_EX_TOOLWINDOW, 0);
            assert_eq!(style & WS_EX_APPWINDOW, 0);
            assert_eq!(
                style & (WS_EX_LAYERED | WS_EX_TRANSPARENT),
                WS_EX_LAYERED | WS_EX_TRANSPARENT
            );

            apply_hints_to_window(&window, &WindowHints::default()).expect("reset");
            let style = window.ex_style();
            assert_eq!(style & WS_EX_TOOLWINDOW, 0);
            assert_ne!(style & WS_EX_APPWINDOW, 0);
            assert_eq!(
                style & WS_EX_TRANSPARENT,
                0,
                "clicks reach the window again"
            );

            // Re-applying the same hints is a no-op.
            apply_hints_to_window(&window, &WindowHints::default()).expect("idempotent");
            assert_eq!(window.ex_style(), style);
        }

        #[test]
        fn a_window_that_is_not_shown_is_not_found_under_the_pointer() {
            let window = TestWindow::new();
            let handle = raw_handle(&window).expect("handle");
            // SAFETY: `window` is alive until the end of this test.
            let found = unsafe { window_at(handle, (4., 4.), 1.5, &[handle]) };
            assert_eq!(found.expect("looked up"), None);
        }

        #[test]
        fn hints_apply_through_a_raw_handle_taken_earlier() {
            let window = TestWindow::new();
            let handle = raw_handle(&window).expect("handle");
            assert!(matches!(handle, RawWindowHandle::Win32(_)));
            let hints = WindowHints {
                layer: WindowLayer::AlwaysOnTop,
                skip_taskbar: true,
                click_through: false,
            };
            // SAFETY: `window` is alive until the end of this test.
            unsafe { apply_hints_to_raw_handle(handle, &hints) }.expect("apply");
            let style = window.ex_style();
            assert_ne!(style & WS_EX_TOPMOST, 0);
            assert_ne!(style & WS_EX_TOOLWINDOW, 0);
        }
    }
}
