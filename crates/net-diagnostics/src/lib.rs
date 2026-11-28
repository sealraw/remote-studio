//! net-diagnostics (P6-03/M17): network tool probes — honest by design.
//!
//! Modules:
//! - [`echo`]   TCP reachability probe (connect + optional banner read).
//! - [`scan`]   bounded TCP port scan (max ports, max concurrency, timeout).
//! - [`dns`]    DNS A/AAAA/PTR lookups through the system resolver.
//! - [`icmp`]  ICMPv4 echo via an unprivileged DGRAM ICMP socket
//!   (`ping_group_range`-gated) — honest `PermissionDenied` when the OS
//!   refuses the socket; traceroute via ICMP time-exceeded with explicit
//!   TTL caps and honest refusal.
//! - [`mdns`]  minimal mDNS/DNS-SD querier (RFC 6762/6763) over multicast
//!   UDP 5353: PTR/SRV/TXT/A queries + response parsing.
//! - [`tls`]   TLS inspection: connect, validate or (policy) pin, report
//!   certificate subject/issuer/NotBefore/NotAfter/SHA-256 SPKI.
//!
//! Everything is a REAL probe against the REAL network stack; failures are
//! typed and never fabricated (spec principle: unavailable ≠ guessed).

pub mod dns;
pub mod echo;
#[allow(unsafe_code)]
pub mod icmp;
pub mod mdns;
pub mod scan;
pub mod tls;
