//! remote-studio-core: Android-facing runtime (cdylib) + testable core wiring.
//!
//! JNI symbols live in `bridge` (Android only); `runtime` is the plain-Rust
//! runtime shared by bridge and host tests.

pub mod bridge;
/// Automation facade: re-exports `automation-engine` for bridge wiring.
pub mod automation {
    pub use app_db::repo::automation::{Outcome, RunRow, ScheduledTask, Snippet};
    pub use automation_engine::{AutomationService, RunResult, MAX_OUTPUT_BYTES};
}
pub mod diagnostics;
pub mod init_trace;
pub mod monitor;
pub mod rdp;
pub mod runtime;
pub mod settings_defs;
#[cfg(target_os = "android")]
pub mod sftp_bridge;
pub mod terminal;
pub mod trust;
pub mod vault_lock;
pub mod vnc;
