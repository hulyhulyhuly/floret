//! Where windows are on the screens, and moving them. GPUI does neither in a way
//! that fits here: it moves no windows, and tells their place in logical pixels,
//! which are of different sizes on screens with different scales.
//!
//! Like the functions of [`crate::window_ext`], these must be called on the main
//! thread, and [`placement`] and [`move_window`] not inside a GPUI update: a window
//! that is moved is told so at once.

use std::time::Duration;

use raw_window_handle::RawWindowHandle;

#[cfg(target_os = "linux")]
use crate::PlatformError;
use crate::Result;

/// A rectangle on the screens, which are measured to the right and down. In physical
/// pixels on Windows and in points on macOS, so it only fits others from here.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScreenRect {
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

impl ScreenRect {
    pub fn right(&self) -> f64 {
        self.left + self.width
    }

    pub fn bottom(&self) -> f64 {
        self.top + self.height
    }
}

/// A window, and the screen that most of it is on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    /// What the user sees of the window: without the invisible borders that Windows
    /// adds for the mouse.
    pub window: ScreenRect,
    /// The screen without the taskbar, the Dock and the menu bar.
    pub screen: ScreenRect,
    /// How long a logical pixel of the window is here.
    pub logical_pixel: f64,
}

/// Where `window` is.
///
/// Fails with [`crate::PlatformError::Unsupported`] on Linux: Wayland tells no
/// program where its windows are.
///
/// # Safety
///
/// The handle must refer to a live window for the duration of the call; on macOS
/// its `ns_view` must point to a valid `NSView`.
pub unsafe fn placement(window: RawWindowHandle) -> Result<Placement> {
    #[cfg(target_os = "windows")]
    {
        win32::placement(window)
    }
    #[cfg(target_os = "macos")]
    {
        // SAFETY: forwarded from this function's own contract.
        unsafe { appkit::placement(window) }
    }
    #[cfg(target_os = "linux")]
    {
        let _ = window;
        Err(PlatformError::unsupported("asking where a window is"))
    }
}

/// Moves what the user sees of `window` to `left` and `top`. With `raise`, it also
/// comes to the front of its layer, without getting the focus.
///
/// Fails with [`crate::PlatformError::Unsupported`] on Linux.
///
/// # Safety
///
/// As for [`placement`].
pub unsafe fn move_window(
    window: RawWindowHandle,
    (left, top): (f64, f64),
    raise: bool,
) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        win32::move_window(window, (left, top), raise)
    }
    #[cfg(target_os = "macos")]
    {
        // SAFETY: forwarded from this function's own contract.
        unsafe { appkit::move_window(window, (left, top), raise) }
    }
    #[cfg(target_os = "linux")]
    {
        let _ = (window, left, top, raise);
        Err(PlatformError::unsupported("moving a window"))
    }
}

/// How long after a drag [`placement`] may still tell an older place of the window.
/// macOS tells a program only about every 100 ms where the user has dragged its window.
pub const SETTLE_TIME: Duration =
    Duration::from_millis(if cfg!(target_os = "macos") { 150 } else { 0 });

/// What the user is doing right now, wherever the pointer is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct UserInput {
    /// The mouse button that windows are dragged with is held.
    pub button: bool,
    /// The key is held with which a window stays where it is let go: Alt on Windows,
    /// and Shift on macOS, which has a use of its own for Option during a drag.
    pub place_freely: bool,
    /// The system is moving or resizing one of our windows for the user. On Windows,
    /// that goes on for a moment after the button is up, and only then is the window
    /// in its last place. Never on macOS, which does not tell.
    pub in_move_loop: bool,
}

/// What the user is doing. Nothing on Linux, where no program is told.
pub fn user_input() -> UserInput {
    #[cfg(target_os = "windows")]
    {
        win32::user_input()
    }
    #[cfg(target_os = "macos")]
    {
        appkit::user_input()
    }
    #[cfg(target_os = "linux")]
    {
        UserInput::default()
    }
}

/// Where to put `window`, which was let go close to something, so that it lines up:
/// with the edges of the `screen`, and with those of the `others` that are its
/// neighbors, to which it keeps the `gap`. `None` if it can stay.
///
/// `reach` is how far it may move for that, in each direction.
pub fn snapped(
    window: ScreenRect,
    others: &[ScreenRect],
    screen: ScreenRect,
    reach: f64,
    gap: f64,
) -> Option<(f64, f64)> {
    let mut lefts = vec![screen.left, screen.right() - window.width];
    let mut tops = vec![screen.top, screen.bottom() - window.height];
    for other in others {
        // How far they are apart; how much they overlap if negative.
        let across = (other.left - window.right()).max(window.left - other.right());
        let down = (other.top - window.bottom()).max(window.top - other.bottom());
        if !(-reach..=gap + reach).contains(&across.max(down)) {
            // Too far away, or one lies on the other, which is not about edges.
            continue;
        }
        let beside_x = [other.right() + gap, other.left - gap - window.width];
        let beside_y = [other.bottom() + gap, other.top - gap - window.height];
        let level_x = [other.left, other.right() - window.width];
        let level_y = [other.top, other.bottom() - window.height];
        if across >= down {
            lefts.extend(beside_x);
            tops.extend(level_y);
        } else {
            lefts.extend(level_x);
            tops.extend(beside_y);
        }
    }
    let left = nearest(window.left, &lefts, reach);
    let top = nearest(window.top, &tops, reach);
    (left != window.left || top != window.top).then_some((left, top))
}

/// The one of `places` that is closest to `from`, or `from` itself if none is
/// within `reach`.
fn nearest(from: f64, places: &[f64], reach: f64) -> f64 {
    places
        .iter()
        .copied()
        .filter(|place| (place - from).abs() <= reach)
        .min_by(|a, b| (a - from).abs().total_cmp(&(b - from).abs()))
        .unwrap_or(from)
}

/// Places for windows of the given `sizes` next to `anchor`: in a column from its
/// top edge down, and in further columns if the `screen` is not high enough. On the
/// right of it, unless there is only room on the left.
///
/// Nothing leaves the screen. If it is too full, windows overlap instead.
pub fn beside(
    anchor: ScreenRect,
    sizes: &[(f64, f64)],
    screen: ScreenRect,
    gap: f64,
) -> Vec<(f64, f64)> {
    let widest = sizes.iter().map(|(width, _)| *width).fold(0., f64::max);
    let room_right = screen.right() - anchor.right();
    let room_left = anchor.left - screen.left;
    let is_right = room_right >= widest + gap || room_right >= room_left;

    // The edge of the current column that is closer to the anchor.
    let mut edge = if is_right {
        anchor.right() + gap
    } else {
        anchor.left - gap
    };
    let mut column_width = 0_f64;
    let mut next_top = anchor.top;
    let mut places = Vec::with_capacity(sizes.len());
    for &(width, height) in sizes {
        let is_first = column_width == 0.;
        if !is_first && next_top + height > screen.bottom() {
            let step = column_width + gap;
            edge += if is_right { step } else { -step };
            column_width = 0.;
            next_top = anchor.top;
        }
        let left = if is_right { edge } else { edge - width };
        let left = left.min(screen.right() - width).max(screen.left);
        let top = next_top.min(screen.bottom() - height).max(screen.top);
        places.push((left, top));
        column_width = column_width.max(width);
        next_top = top + height + gap;
    }
    places
}

#[cfg(target_os = "windows")]
mod win32 {
    use std::io;
    use std::ptr;

    use raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::Foundation::{HWND, RECT};
    use windows_sys::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VIRTUAL_KEY, VK_LBUTTON, VK_MENU, VK_RBUTTON,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GUI_INMOVESIZE, GUITHREADINFO, GetGUIThreadInfo, GetSystemMetrics, GetWindowRect, HWND_TOP,
        SM_SWAPBUTTON, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER, SetWindowPos,
    };

    use super::{Placement, ScreenRect, UserInput};
    use crate::Result;
    use crate::window_ext::win32::hwnd;

    /// `USER_DEFAULT_SCREEN_DPI`.
    const DPI_AT_FULL_SCALE: f64 = 96.;
    const EMPTY: RECT = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };

    impl From<RECT> for ScreenRect {
        fn from(rect: RECT) -> Self {
            Self {
                left: f64::from(rect.left),
                top: f64::from(rect.top),
                width: f64::from(rect.right - rect.left),
                height: f64::from(rect.bottom - rect.top),
            }
        }
    }

    /// The window with its invisible borders, which is what `SetWindowPos` moves.
    fn outer_rect(hwnd: HWND) -> Result<RECT> {
        let mut rect = EMPTY;
        // SAFETY: plain call on a window handle; `rect` outlives it.
        if unsafe { GetWindowRect(hwnd, &mut rect) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(rect)
    }

    fn visible_rect(hwnd: HWND) -> Result<RECT> {
        let outer = outer_rect(hwnd)?;
        let mut rect = EMPTY;
        // SAFETY: the attribute is a RECT, and `rect` outlives the call.
        let result = unsafe {
            DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS as u32,
                ptr::from_mut(&mut rect).cast(),
                size_of::<RECT>() as u32,
            )
        };
        // Not known for a window that has never been shown.
        let is_known = result >= 0 && rect.right > rect.left && rect.bottom > rect.top;
        Ok(if is_known { rect } else { outer })
    }

    pub(super) fn user_input() -> UserInput {
        // The highest bit, which makes the number negative, says that it is down.
        // SAFETY: plain call.
        let is_down = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(i32::from(key)) } < 0;
        // That function takes no notice of swapped buttons.
        // SAFETY: plain call.
        let is_swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
        UserInput {
            button: is_down(if is_swapped { VK_RBUTTON } else { VK_LBUTTON }),
            place_freely: is_down(VK_MENU),
            in_move_loop: in_move_loop(),
        }
    }

    /// Whether the system moves or resizes a window of this thread for the user.
    fn in_move_loop() -> bool {
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            flags: 0,
            hwndActive: ptr::null_mut(),
            hwndFocus: ptr::null_mut(),
            hwndCapture: ptr::null_mut(),
            hwndMenuOwner: ptr::null_mut(),
            hwndMoveSize: ptr::null_mut(),
            hwndCaret: ptr::null_mut(),
            rcCaret: EMPTY,
        };
        // SAFETY: read-only query; `info` outlives it. If it fails, no flag is set.
        unsafe { GetGUIThreadInfo(GetCurrentThreadId(), &mut info) };
        info.flags & GUI_INMOVESIZE != 0
    }

    pub(super) fn placement(handle: RawWindowHandle) -> Result<Placement> {
        let hwnd = hwnd(handle)?;
        let mut monitor = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            rcMonitor: EMPTY,
            rcWork: EMPTY,
            dwFlags: 0,
        };
        // SAFETY: plain calls; the flag makes sure that there is a monitor, and
        // `monitor` outlives them.
        let found = unsafe {
            GetMonitorInfoW(
                MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST),
                &mut monitor,
            )
        };
        if found == 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Placement {
            window: visible_rect(hwnd)?.into(),
            screen: monitor.rcWork.into(),
            // SAFETY: plain call on a window handle, which has just been used.
            logical_pixel: f64::from(unsafe { GetDpiForWindow(hwnd) }) / DPI_AT_FULL_SCALE,
        })
    }

    pub(super) fn move_window(
        handle: RawWindowHandle,
        (left, top): (f64, f64),
        raise: bool,
    ) -> Result<()> {
        let hwnd = hwnd(handle)?;
        let (outer, visible) = (outer_rect(hwnd)?, visible_rect(hwnd)?);
        let x = left.round() as i32 + outer.left - visible.left;
        let y = top.round() as i32 + outer.top - visible.top;
        let mut flags = SWP_NOSIZE | SWP_NOACTIVATE;
        if !raise {
            flags |= SWP_NOZORDER;
        }
        // SAFETY: plain call on a window handle.
        if unsafe { SetWindowPos(hwnd, HWND_TOP, x, y, 0, 0, flags) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod appkit {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSScreen};
    use objc2_foundation::{NSPoint, NSRect};
    use raw_window_handle::RawWindowHandle;

    use super::{Placement, ScreenRect, UserInput};
    use crate::window_ext::appkit::{main_thread, window_of};
    use crate::{PlatformError, Result};

    pub(super) fn user_input() -> UserInput {
        UserInput {
            button: NSEvent::pressedMouseButtons() & 1 != 0,
            place_freely: NSEvent::modifierFlags_class().contains(NSEventModifierFlags::Shift),
            in_move_loop: false,
        }
    }

    /// AppKit measures from the bottom of the first screen up. The height of that one
    /// turns this around.
    fn first_screen_height(main_thread: MainThreadMarker) -> Result<f64> {
        NSScreen::screens(main_thread)
            .firstObject()
            .map(|screen| screen.frame().size.height)
            .ok_or_else(no_screen)
    }

    fn no_screen() -> PlatformError {
        PlatformError::InvalidWindowHandle("the window is on no screen")
    }

    fn from_top(rect: NSRect, first_screen_height: f64) -> ScreenRect {
        ScreenRect {
            left: rect.origin.x,
            top: first_screen_height - (rect.origin.y + rect.size.height),
            width: rect.size.width,
            height: rect.size.height,
        }
    }

    /// # Safety
    ///
    /// For an AppKit handle, `ns_view` must point to a live `NSView`.
    pub(super) unsafe fn placement(handle: RawWindowHandle) -> Result<Placement> {
        let main_thread = main_thread()?;
        // SAFETY: forwarded from this function's own contract.
        let window = unsafe { window_of(handle, main_thread) }?;
        let height = first_screen_height(main_thread)?;
        let screen = window
            .screen()
            .or_else(|| NSScreen::mainScreen(main_thread))
            .ok_or_else(no_screen)?;
        Ok(Placement {
            window: from_top(window.frame(), height),
            screen: from_top(screen.visibleFrame(), height),
            // Points are logical pixels.
            logical_pixel: 1.,
        })
    }

    /// # Safety
    ///
    /// For an AppKit handle, `ns_view` must point to a live `NSView`.
    pub(super) unsafe fn move_window(
        handle: RawWindowHandle,
        (left, top): (f64, f64),
        raise: bool,
    ) -> Result<()> {
        let main_thread = main_thread()?;
        // SAFETY: forwarded from this function's own contract.
        let window = unsafe { window_of(handle, main_thread) }?;
        let height = first_screen_height(main_thread)?;
        window.setFrameTopLeftPoint(NSPoint::new(left, height - top));
        if raise {
            window.orderFrontRegardless();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: ScreenRect = ScreenRect {
        left: 0.,
        top: 0.,
        width: 1000.,
        height: 600.,
    };

    fn rect(left: f64, top: f64, width: f64, height: f64) -> ScreenRect {
        ScreenRect {
            left,
            top,
            width,
            height,
        }
    }

    const REACH: f64 = 10.;
    const GAP: f64 = 8.;

    fn snapped_to(window: ScreenRect, others: &[ScreenRect]) -> Option<(f64, f64)> {
        snapped(window, others, SCREEN, REACH, GAP)
    }

    #[test]
    fn a_window_let_go_next_to_another_keeps_the_gap_and_is_level_with_it() {
        let other = rect(400., 200., 200., 150.);
        for (dropped, snapped) in [
            // Right, left, below and above; too close or too far away.
            ((611., 205.), (608., 200.)),
            ((602., 195.), (608., 200.)),
            ((297., 206.), (292., 200.)),
            ((393., 361.), (400., 358.)),
            ((406., 85.), (400., 92.)),
            // Level at the lower or right edge, if that one is closer.
            ((610., 247.), (608., 250.)),
            ((497., 360.), (500., 358.)),
        ] {
            let window = rect(dropped.0, dropped.1, 100., 100.);
            assert_eq!(snapped_to(window, &[other]), Some(snapped), "{dropped:?}");
            let window = rect(snapped.0, snapped.1, 100., 100.);
            assert_eq!(snapped_to(window, &[other]), None, "it can stay there");
        }
    }

    #[test]
    fn the_edges_of_the_screen_count_without_a_gap() {
        let (window, others) = (|left, top| rect(left, top, 200., 100.), &[]);
        assert_eq!(snapped_to(window(7., 300.), others), Some((0., 300.)));
        assert_eq!(snapped_to(window(-6., 4.), others), Some((0., 0.)));
        assert_eq!(snapped_to(window(795., 507.), others), Some((800., 500.)));
        // Pushed out on purpose.
        assert_eq!(snapped_to(window(-60., 300.), others), None);
    }

    #[test]
    fn what_is_not_a_neighbor_does_not_matter() {
        let other = rect(400., 200., 200., 150.);
        for (left, top) in [
            // Free on all sides.
            (640., 260.),
            // At the height of the other one, but far away.
            (750., 203.),
            // One lies on the other.
            (404., 203.),
            (450., 230.),
        ] {
            let window = rect(left, top, 100., 100.);
            assert_eq!(snapped_to(window, &[other]), None, "{left}, {top}");
        }
    }

    #[test]
    fn the_closest_edge_wins() {
        // Between two others, 4 away from the place next to one and 2 from the other.
        let others = [rect(100., 200., 200., 150.), rect(416., 200., 200., 150.)];
        let window = rect(306., 200., 100., 100.);
        assert_eq!(snapped_to(window, &others), Some((308., 200.)));
    }

    #[test]
    fn windows_go_below_each_other_on_the_right() {
        let places = beside(
            rect(100., 50., 200., 150.),
            &[(200., 100.), (300., 100.)],
            SCREEN,
            10.,
        );
        assert_eq!(places, [(310., 50.), (310., 160.)]);
    }

    #[test]
    fn they_go_to_the_left_if_only_there_is_room() {
        let places = beside(
            rect(750., 50., 200., 150.),
            &[(200., 100.), (300., 100.)],
            SCREEN,
            10.,
        );
        // Side by side with the anchor, whatever their width is.
        assert_eq!(places, [(540., 50.), (440., 160.)]);
    }

    #[test]
    fn what_does_not_fit_below_starts_another_column() {
        let sizes = [(100., 250.), (150., 250.), (100., 250.)];
        let places = beside(rect(100., 50., 200., 150.), &sizes, SCREEN, 10.);
        assert_eq!(places, [(310., 50.), (310., 310.), (470., 50.)]);

        let places = beside(rect(700., 50., 200., 150.), &sizes, SCREEN, 10.);
        assert_eq!(places, [(590., 50.), (540., 310.), (430., 50.)]);
    }

    #[test]
    fn nothing_leaves_the_screen() {
        // Another screen, to the left of the first one and higher.
        let screen = rect(-800., -200., 800., 500.);
        for anchor in [
            rect(-790., 200., 300., 90.),
            rect(-300., -190., 290., 400.),
            rect(-795., -195., 790., 490.),
        ] {
            let sizes = [(300., 200.), (400., 450.), (250., 90.), (350., 300.)];
            for (place, size) in beside(anchor, &sizes, screen, 8.).iter().zip(sizes) {
                let window = rect(place.0, place.1, size.0, size.1);
                assert!(
                    window.left >= screen.left
                        && window.top >= screen.top
                        && window.right() <= screen.right()
                        && window.bottom() <= screen.bottom(),
                    "{window:?} next to {anchor:?}"
                );
            }
        }
        // Not even one that is larger than the screen, as far as that is possible.
        let places = beside(rect(-500., 0., 90., 90.), &[(900., 600.)], screen, 8.);
        assert_eq!(places, [(-800., -200.)]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_offers_nothing_of_this() {
        let handle = RawWindowHandle::Xlib(raw_window_handle::XlibWindowHandle::new(1));
        // SAFETY: the Linux path never uses the handle.
        let (place, moved) = unsafe { (placement(handle), move_window(handle, (0., 0.), false)) };
        assert!(matches!(place, Err(PlatformError::Unsupported { .. })));
        assert!(matches!(moved, Err(PlatformError::Unsupported { .. })));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn a_window_is_where_it_was_moved_to() {
        use std::num::NonZeroIsize;
        use std::ptr;

        use raw_window_handle::Win32WindowHandle;
        use windows_sys::Win32::UI::HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext,
        };
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, WS_POPUP,
        };

        // Like the app. Otherwise Windows converts some coordinates and not others.
        // SAFETY: only changes what this thread is told, which ends with the test.
        unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        let class = crate::win32::to_wide("STATIC");
        // SAFETY: creates a hidden window of a system class, which belongs to this
        // thread and is destroyed below.
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                ptr::null(),
                WS_POPUP,
                10,
                20,
                300,
                200,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        let handle = RawWindowHandle::Win32(Win32WindowHandle::new(
            NonZeroIsize::new(hwnd as isize).expect("a window"),
        ));
        // SAFETY: the window lives until it is destroyed below.
        let (before, moved, after) = unsafe {
            (
                placement(handle),
                move_window(handle, (70., 80.), false),
                placement(handle),
            )
        };
        // SAFETY: as above; nothing uses the handle afterwards.
        unsafe { DestroyWindow(hwnd) };
        let (before, after) = (before.expect("place"), after.expect("place"));
        moved.expect("moved");
        assert_eq!(before.window, rect(10., 20., 300., 200.));
        assert_eq!(after.window, rect(70., 80., 300., 200.));
        assert!(after.screen.width > 0. && after.screen.height > 0.);
    }
}
