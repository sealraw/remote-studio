//! rdp-engine: RDP client engine (Phase 5) over IronRDP 0.17 / ironrdp-tokio 0.12.
//!
//! Real protocol implementation — no fake servers, no simulated sessions
//! (rdp-spec.md testing gates; D-027 gate passed for the aarch64-android
//! cross-build). What lives here:
//!
//! - `config`: `ConnectorConfig` built from a `ConnectionProfile` + vault
//!   secrets (NLA credentials never leave the vault path);
//! - `negotiation`: typed X.224 negotiation mapping (`SecurityProtocol`
//!   requested vs confirmed; failure codes verbatim, never swallowed);
//! - `tls`: tokio-rustls upgrade with a real server-certificate policy
//!   (TOFU via the known-hosts trust store, strict pin) — never a silent
//!   bypass; CredSSP resumption disabled (ms-cssp §5.1: TLS session
//!   resumption is not supported);
//! - `error`: IronRDP `ConnectorError` → app `ErrorCode` taxonomy
//!   (negotiation vs auth vs host-key vs IO, messages verbatim).
//!
//! P5-01 scope: connection establishment (X.224 + TLS + CredSSP/NLA +
//! finalize) verified down to wire/codec level with IronRDP's own codecs;
//! full-session framing against a real Windows host remains an external
//! blocker recorded in PROJECT-STATUS.

pub mod cliprdr;
pub mod compositor;
pub mod config;
pub mod error;
pub mod input;
pub mod negotiation;
pub mod session;
pub mod tls;

pub use cliprdr::{ClipTextHandle, ClipTextState, CF_UNICODETEXT};
pub use compositor::SessionStage;
pub use config::{ConnectorConfig, DesktopSize};
pub use error::map_connector_error;
pub use negotiation::{parse_confirm, requested_protocols, NegoOutcome};
pub use session::{connect as rdp_connect, RdpConnected};
/// Framed TLS session stream (`P5-03` service holds it between pumps).
pub type TlsFramed =
    ironrdp_tokio::TokioFramed<tokio_rustls::client::TlsStream<tokio::net::TcpStream>>;
pub use tls::{tls_upgrade, TlsPolicy};
