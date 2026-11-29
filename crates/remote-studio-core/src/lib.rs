//! remote-studio-core: Android-facing runtime (cdylib) + testable core wiring.
//!
//! JNI symbols live in `bridge` (Android only); `runtime` is the plain-Rust
//! runtime shared by bridge and host tests.

pub mod bridge;
pub mod monitor;
pub mod rdp;
pub mod runtime;
pub mod settings_defs;
#[cfg(target_os = "android")]
pub mod sftp_bridge;
pub mod terminal;
pub mod trust;
pub mod vnc;
