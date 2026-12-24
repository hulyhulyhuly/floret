//! Reopening the running app (Dock icon clicked, opened again from Finder).
//!
//! macOS does not start a bundled app twice; it asks the running one to show
//! itself. GPUI passes that on as `Application::on_reopen`, but only while the
//! app has no visible window. A tile on the desktop is one, so with a note
//! pinned the Dock icon would never bring the closed main window back.
//!
//! On Windows and Linux a second start reaches the app through
//! [`crate::single_instance`], and this module does nothing.

use crate::Result;

/// Makes GPUI report every reopen request, whether or not a window is visible.
/// The app then decides itself what to show. Repeated calls change nothing.
///
/// Must be called on the main thread after the app event loop has started.
pub fn report_every_reopen() -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        macos::report_every_reopen()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(())
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::sync::OnceLock;

    use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
    use objc2::{MainThreadMarker, sel};
    use objc2_app_kit::NSApplication;

    use crate::{PlatformError, Result};

    /// `applicationShouldHandleReopen:hasVisibleWindows:`
    type ShouldHandleReopen =
        unsafe extern "C-unwind" fn(&AnyObject, Sel, *mut AnyObject, Bool) -> Bool;

    /// The delegate's own implementation, called by [`should_handle_reopen`].
    static ORIGINAL: OnceLock<ShouldHandleReopen> = OnceLock::new();

    pub(super) fn report_every_reopen() -> Result<()> {
        let mtm = MainThreadMarker::new()
            .ok_or(PlatformError::NotMainThread("watching for reopen requests"))?;
        let delegate = NSApplication::sharedApplication(mtm)
            .delegate()
            .ok_or(PlatformError::unsupported("reopening without a delegate"))?;
        let delegate: &AnyObject = (*delegate).as_ref();
        wrap(delegate.class())
    }

    pub(super) fn wrap(delegate_class: &AnyClass) -> Result<()> {
        let method = delegate_class
            .instance_method(sel!(applicationShouldHandleReopen:hasVisibleWindows:))
            .ok_or(PlatformError::unsupported("reopening with this delegate"))?;
        ORIGINAL.get_or_init(|| {
            // SAFETY: AppKit calls the method with exactly this signature.
            let original =
                unsafe { std::mem::transmute::<Imp, ShouldHandleReopen>(method.implementation()) };
            let replacement: ShouldHandleReopen = should_handle_reopen;
            // SAFETY: as above, and the replacement has the same signature.
            // AppKit can only call it on this thread, after `ORIGINAL` is set.
            unsafe {
                method.set_implementation(std::mem::transmute::<ShouldHandleReopen, Imp>(
                    replacement,
                ));
            }
            original
        });
        Ok(())
    }

    /// Tells the delegate that no window is visible, which is what makes GPUI
    /// call `on_reopen`. AppKit keeps its own flag for its default handling.
    unsafe extern "C-unwind" fn should_handle_reopen(
        this: &AnyObject,
        selector: Sel,
        app: *mut AnyObject,
        _has_visible_windows: Bool,
    ) -> Bool {
        match ORIGINAL.get() {
            // SAFETY: the arguments AppKit passed, for the method it called.
            Some(original) => unsafe { original(this, selector, app, Bool::NO) },
            None => Bool::YES,
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use objc2::rc::Retained;
    use objc2::runtime::{AnyObject, Bool, ClassBuilder, NSObject, Sel};
    use objc2::{ClassType as _, msg_send, sel};

    static REPORTED: AtomicUsize = AtomicUsize::new(0);

    /// Like GPUI's delegate: reports only when no window is visible.
    extern "C-unwind" fn delegate_reopen(
        _: &AnyObject,
        _: Sel,
        _: *mut AnyObject,
        has_visible_windows: Bool,
    ) -> Bool {
        if !has_visible_windows.as_bool() {
            REPORTED.fetch_add(1, Ordering::Relaxed);
        }
        Bool::YES
    }

    #[test]
    fn a_visible_window_no_longer_hides_the_request() {
        let mut builder =
            ClassBuilder::new(c"FloretTestAppDelegate", NSObject::class()).expect("a new class");
        // SAFETY: the function has the signature of the selector.
        unsafe {
            builder.add_method(
                sel!(applicationShouldHandleReopen:hasVisibleWindows:),
                delegate_reopen as extern "C-unwind" fn(_, _, _, _) -> _,
            );
        }
        let class = builder.register();
        // SAFETY: `new` of an `NSObject` subclass without extra state.
        let delegate: Retained<AnyObject> = unsafe { msg_send![class, new] };
        let reopen = |visible: bool| -> bool {
            // SAFETY: the method added above; it ignores the application.
            unsafe {
                msg_send![
                    &*delegate,
                    applicationShouldHandleReopen: std::ptr::null_mut::<AnyObject>(),
                    hasVisibleWindows: visible,
                ]
            }
        };

        assert!(reopen(true));
        assert_eq!(REPORTED.load(Ordering::Relaxed), 0);

        super::macos::wrap(class).expect("wrap");
        super::macos::wrap(class).expect("wrapping twice changes nothing");
        assert!(reopen(true));
        assert!(reopen(false));
        assert_eq!(REPORTED.load(Ordering::Relaxed), 2);
    }
}
