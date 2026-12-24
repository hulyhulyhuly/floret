//! Terminal output for the GUI build.
//!
//! Release builds on Windows use the GUI subsystem so double-clicking Floret
//! (or launching it at login) does not flash a console window. Such a
//! process starts without a console, so `floret --version` typed into a
//! terminal would print nothing. [`attach_parent_console`] connects it to
//! the console of the shell that started it, just before printing.
//!
//! macOS and Linux processes always inherit their terminal; there it is a
//! no-op.

/// Attaches the process to its parent's console if it has no usable standard
/// output yet, so `println!`/`eprintln!` reach the terminal that launched
/// it. Returns whether a console was attached.
///
/// Call it only right before printing CLI output (`--version`, `--help`,
/// usage errors): attaching ties the process to that console, which a GUI
/// session must not be.
///
/// Standard output redirected to a file or pipe (`floret --version > v.txt`)
/// is already usable, so nothing happens. A redirected standard error alone
/// (`floret --version 2>nul`) does not prevent attaching and stays
/// redirected. In a debug build (console subsystem) the handles are valid, so
/// this does nothing.
pub fn attach_parent_console() -> bool {
    imp::attach_parent_console()
}

#[cfg(target_os = "windows")]
mod imp {
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Console::{
        ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_HANDLE,
        STD_OUTPUT_HANDLE, SetStdHandle,
    };

    pub(super) fn attach_parent_console() -> bool {
        if usable_handle(STD_OUTPUT_HANDLE).is_some() {
            return false;
        }
        // Attaching replaces the standard handles with console ones, even a
        // redirected one, so remember where stderr pointed.
        let redirected_stderr = usable_handle(STD_ERROR_HANDLE);
        // SAFETY: plain Win32 call without pointers; it fails harmlessly
        // (returns 0) when the parent has no console or one is attached.
        let attached = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) } != 0;
        if attached {
            if let Some(handle) = redirected_stderr {
                // SAFETY: the handle was this process's stderr a moment ago
                // and attaching does not close it.
                unsafe { SetStdHandle(STD_ERROR_HANDLE, handle) };
            }
        } else {
            tracing::debug!(
                error = %std::io::Error::last_os_error(),
                "no parent console to attach to"
            );
        }
        attached
    }

    fn usable_handle(which: STD_HANDLE) -> Option<HANDLE> {
        // SAFETY: `GetStdHandle` only reads the process parameters.
        let handle: HANDLE = unsafe { GetStdHandle(which) };
        (!handle.is_null() && handle != INVALID_HANDLE_VALUE).then_some(handle)
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    pub(super) const fn attach_parent_console() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attaching_is_harmless_when_output_already_works() {
        // The test harness has working (captured or console) handles, so
        // nothing must be attached and output keeps going where it went.
        assert!(!attach_parent_console());
    }
}
