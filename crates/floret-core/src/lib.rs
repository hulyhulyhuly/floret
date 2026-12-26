//! Floret core: the GUI-free heart of the application.
//!
//! This crate owns the domain model, persistence, configuration, i18n and
//! Markdown helpers. It must never depend on GPUI or any OS-integration crate,
//! so that everything here stays unit-testable on a headless CI runner.

mod color;
pub mod config;
pub mod error;
pub mod fuzzy;
pub mod i18n;
pub mod links;
pub mod markdown;
pub mod model;
pub mod search;
pub mod storage;
pub mod url;

pub use error::{CoreError, Result};
pub use fuzzy::fuzzy_score;

/// Stable application identifier used for data directories, autostart entries
/// and single-instance keys. Changing it orphans existing user data.
pub const APP_ID: &str = "floret";

/// Human-readable application name.
pub const APP_NAME: &str = "Floret";

/// Crate version, shared by every workspace member.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smoke_constants_are_consistent() {
        assert_eq!(APP_ID, APP_NAME.to_lowercase());
        assert!(!VERSION.is_empty());
    }
}
