//! ssh-engine: real SSH transport over russh 0.65 (D-004), P2-01.
//!
//! Implements `connection_manager::ProtocolEngine` for the `ssh` tag:
//! dial TCP → verify host key (TOFU into app-db known_hosts / strict pinned
//! fingerprint) → authenticate per profile AuthConfig (password secret from
//! credential-vault). Honest outcomes only: `Connected` after a real
//! key-check + auth success.

pub mod engine;
pub mod hostkey;
pub mod sshd_fixture;

pub use engine::{SshEngine, SshHandler};
pub use hostkey::{
    decision_to_result, openssh_fingerprint, verifier_for, HostKeyDecision, HostKeyVerifier,
    StrictVerifier, TofuVerifier,
};
pub use sshd_fixture::SshdFixture;
