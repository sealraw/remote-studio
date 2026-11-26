//! connection-manager: profiles, lifecycle, policy, registry, engine dispatch (P1-04).

use app_errors::{AppError, AppResult};

pub mod engine;
pub mod lifecycle;
pub mod manager;
pub mod policy;
pub mod profile;
pub mod profile_store;
pub mod registry;

pub use engine::{EngineRegistry, ProtocolEngine};
pub use lifecycle::{ConnState, Event, Lifecycle};
pub use manager::ConnectionManager;
pub use policy::ReconnectPolicy;
pub use profile::{
    AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
    TransportConfig,
};
pub use registry::{SessionEntry, SessionId, SessionRegistry};

/// OS-entropy bytes (thin wrapper so policy jitter has a stable source).
pub fn random_bytes(buf: &mut [u8]) -> AppResult<()> {
    getrandom::fill(buf).map_err(|e| {
        AppError::new(
            app_errors::ErrorCode::Internal,
            format!("entropy unavailable: {e}"),
        )
    })
}
