//! Pure-Rust, GUI-free Model Context Protocol (MCP) server for a Floret library.
//!
//! `floret-mcp` speaks line-delimited JSON-RPC 2.0 over stdio and works directly
//! on Floret's plain-file storage (`notes/<uuid>.md` + `meta/<uuid>.json`) via
//! `floret-core`. It requires no async runtime, no GPUI, and no running desktop
//! session.
//!
//! # Embedding and Live IPC Notifications
//!
//! [`McpService`] defaults to [`NoopNotifier`] so library callers and tests
//! stay purely file-based. Both the standalone `floret-mcp` binary and
//! `floret-cli mcp` inject Floret's single-instance IPC notifier with
//! [`McpService::with_notifier`]:
//!
//! ```no_run
//! use floret_mcp::{ChangeEvent, McpService, ServiceOptions, run_process_stdio};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let service = McpService::open(&ServiceOptions::default())?
//!     .with_notifier(|_event: &ChangeEvent| false);
//! run_process_stdio(&service)?;
//! # Ok(())
//! # }
//! ```

pub mod backend;
pub mod error;
pub mod note_id;
pub mod output;
pub mod protocol;
pub mod resources;
pub mod server;
pub mod tools;

pub use backend::{ChangeEvent, McpService, NoopNotifier, NoteNotifier, ServiceOptions};
pub use error::{ErrorKind, ServiceError, ServiceResult};
pub use server::{Server, run_process_stdio, run_stdio};
