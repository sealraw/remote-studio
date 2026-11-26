//! remote-studio-core: Android-facing runtime (cdylib) + testable core wiring.
//!
//! JNI symbols live in `bridge` (Android only); `runtime` is the plain-Rust
//! runtime shared by bridge and host tests.

pub mod bridge;
pub mod runtime;
pub mod settings_defs;
pub mod terminal;
pub mod trust;
