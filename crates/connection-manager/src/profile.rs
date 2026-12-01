//! Connection profiles: typed, validated model (P1-04).
//!
//! Secrets are referenced by vault `SecretId` — never embedded in profiles.

use app_errors::{AppError, AppResult, ErrorCode};
use serde::{Deserialize, Serialize};

/// Protocol identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProtocolType {
    Ssh,
    Sftp,
    Vnc,
    Rdp,
    Mosh,
    Telnet,
    Serial,
}

impl ProtocolType {
    /// Canonical lowercase tag (stored in DB + events).
    pub fn tag(self) -> &'static str {
        match self {
            ProtocolType::Ssh => "ssh",
            ProtocolType::Sftp => "sftp",
            ProtocolType::Vnc => "vnc",
            ProtocolType::Rdp => "rdp",
            ProtocolType::Mosh => "mosh",
            ProtocolType::Telnet => "telnet",
            ProtocolType::Serial => "serial",
        }
    }

    /// Parses a protocol tag.
    pub fn from_tag(tag: &str) -> AppResult<Self> {
        match tag {
            "ssh" => Ok(ProtocolType::Ssh),
            "sftp" => Ok(ProtocolType::Sftp),
            "vnc" => Ok(ProtocolType::Vnc),
            "rdp" => Ok(ProtocolType::Rdp),
            "mosh" => Ok(ProtocolType::Mosh),
            "telnet" => Ok(ProtocolType::Telnet),
            "serial" => Ok(ProtocolType::Serial),
            _ => Err(AppError::new(
                ErrorCode::ProfileInvalid,
                format!("unknown protocol '{tag}'"),
            )),
        }
    }
}

/// Host specification: DNS name, IPv4, or IPv6 (parsed, not just a string).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostSpec {
    /// DNS hostname (RFC 1123 label rules).
    Dns(String),
    /// Dotted-quad IPv4.
    Ipv4(String),
    /// Text IPv6 (normalized lowercase).
    Ipv6(String),
}

impl HostSpec {
    /// Parses a host string into a typed spec (validates format).
    pub fn parse(host: &str) -> AppResult<Self> {
        let host = host.trim();
        if host.is_empty() {
            return Err(field_error("host", "empty host"));
        }
        // IPv6: contains ':' and parses.
        if host.contains(':') {
            let norm = host.to_ascii_lowercase();
            if crate::profile::ipv6_valid(&norm) {
                return Ok(HostSpec::Ipv6(norm));
            }
            return Err(field_error("host", "invalid IPv6 address"));
        }
        // IPv4: exactly 4 decimal octets 0..=255.
        let octets: Vec<&str> = host.split('.').collect();
        if octets.len() == 4
            && octets.iter().all(|o| {
                !o.is_empty()
                    && o.len() <= 3
                    && o.bytes().all(|b| b.is_ascii_digit())
                    && !(o.len() > 1 && o.starts_with('0'))
                    && o.parse::<u16>().map(|v| v <= 255).unwrap_or(false)
            })
        {
            return Ok(HostSpec::Ipv4(host.to_string()));
        }
        // A numeric dotted-quad that failed the octet check is malformed IPv4,
        // not a DNS name — reject instead of falling through.
        if octets.len() == 4
            && octets
                .iter()
                .all(|o| !o.is_empty() && o.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(field_error("host", "malformed IPv4 address"));
        }
        // DNS: RFC 1123 — labels 1..=63, alnum+hyphen, no leading/trailing hyphen.
        if crate::profile::dns_valid(host) {
            return Ok(HostSpec::Dns(host.to_string()));
        }
        Err(field_error(
            "host",
            "not a valid DNS name, IPv4, or IPv6 address",
        ))
    }

    /// The host string.
    pub fn as_str(&self) -> &str {
        match self {
            HostSpec::Dns(s) | HostSpec::Ipv4(s) | HostSpec::Ipv6(s) => s,
        }
    }
}

/// Authentication configuration. Secrets are vault references only.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum AuthConfig {
    None,
    /// Password stored in the vault.
    Password {
        secret_id: String,
    },
    /// SSH key: private key in vault, optional passphrase in vault.
    Key {
        private_key_secret_id: String,
        passphrase_secret_id: Option<String>,
    },
    /// SSH agent (no stored secret).
    Agent,
    /// Keyboard-interactive; password answered from the vault's first
    /// `password`-kind secret (P2-02: single-prompt flow).
    KeyboardInteractive {
        password_secret_id: String,
    },
}

/// Transport configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum TransportConfig {
    /// Direct TCP to host:port.
    Tcp,
    /// WebSocket (ws:// or wss:// determined by tls flag).
    WebSocket { tls: bool, path: String },
    /// Tunnel through an SSH jump host profile.
    SshTunnel { jump_profile_id: String },
}

/// Security configuration (host-key policy / pinning / protocol security).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SecurityConfig {
    /// TOFU (trust on first use) or strict (pinned fingerprint required).
    pub host_key_policy: HostKeyPolicy,
    /// Pinned fingerprint (hex) for strict mode.
    pub pinned_fingerprint: Option<String>,
    /// Allowed VNC security types (e.g. ["tls","vnc-auth"]); empty = defaults.
    pub allowed_security_types: Vec<String>,
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            host_key_policy: HostKeyPolicy::Tofu,
            pinned_fingerprint: None,
            allowed_security_types: Vec::new(),
        }
    }
}

/// Host key verification policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostKeyPolicy {
    /// Trust on first use (record + confirm on change).
    Tofu,
    /// Only the pinned fingerprint is accepted.
    Strict,
}

/// Timeout configuration (ms, all range-validated).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TimeoutConfig {
    /// TCP/handshake connect timeout.
    pub connect_ms: u32,
    /// Post-connect read timeout (0 = none).
    pub read_ms: u32,
    /// Write timeout (0 = none).
    pub write_ms: u32,
    /// Keepalive interval seconds (0 = off).
    pub keepalive_interval_s: u32,
    /// Auth/handshake budget in ms (session defaults only; `None` = dial
    /// falls back to `connect_ms` — profiles never persist this field).
    #[serde(default)]
    pub handshake_ms: Option<u64>,
}

impl Default for TimeoutConfig {
    fn default() -> Self {
        Self {
            connect_ms: 15_000,
            read_ms: 0,
            write_ms: 0,
            keepalive_interval_s: 30,
            handshake_ms: None,
        }
    }
}

/// A connection profile (validated on construction).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnectionProfile {
    /// Stable profile id (UUID string).
    pub id: String,
    /// Display name, 1..=100 chars after trim.
    pub name: String,
    /// Parsed host spec.
    pub host: HostSpec,
    /// TCP port (1..=65535; 0 reserved for Serial).
    pub port: u16,
    /// Protocol.
    pub protocol: ProtocolType,
    /// Remote login user (1..=64 chars after trim; required for all
    /// network protocols).
    pub username: String,
    /// Auth configuration.
    pub auth: AuthConfig,
    /// Transport configuration.
    pub transport: TransportConfig,
    /// Security configuration.
    pub security: SecurityConfig,
    /// Timeouts.
    pub timeouts: TimeoutConfig,
}

impl ConnectionProfile {
    /// Creates and validates a profile.
    #[allow(clippy::too_many_arguments)] // all fields are required; builder adds no safety here
    pub fn new(
        id: String,
        name: String,
        host: HostSpec,
        port: u16,
        protocol: ProtocolType,
        username: String,
        auth: AuthConfig,
        transport: TransportConfig,
        security: SecurityConfig,
        timeouts: TimeoutConfig,
    ) -> AppResult<Self> {
        let profile = Self {
            id,
            name: name.trim().to_string(),
            host,
            port,
            protocol,
            username: username.trim().to_string(),
            auth,
            transport,
            security,
            timeouts,
        };
        profile.validate()?;
        Ok(profile)
    }

    /// Validates all fields; returns the first violation as a typed error.
    pub fn validate(&self) -> AppResult<()> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > 100 {
            return Err(field_error("name", "must be 1..=100 characters"));
        }
        let username = self.username.trim();
        if username.is_empty() || username.chars().count() > 64 {
            return Err(field_error("username", "must be 1..=64 characters"));
        }
        if self.protocol == ProtocolType::Serial {
            // serial has no host/port (device path carried in transport-agnostic
            // way later); host must still be set but port is ignored.
        } else if self.port == 0 {
            return Err(field_error("port", "must be 1..=65535"));
        }
        if self.timeouts.connect_ms < 1000 || self.timeouts.connect_ms > 120_000 {
            return Err(field_error("timeouts.connect_ms", "must be 1000..=120000"));
        }
        if self.timeouts.read_ms > 3_600_000 {
            return Err(field_error("timeouts.read_ms", "must be 0..=3600000"));
        }
        if self.timeouts.write_ms > 3_600_000 {
            return Err(field_error("timeouts.write_ms", "must be 0..=3600000"));
        }
        if self.timeouts.keepalive_interval_s > 3600 {
            return Err(field_error(
                "timeouts.keepalive_interval_s",
                "must be 0..=3600",
            ));
        }
        if self.security.host_key_policy == HostKeyPolicy::Strict
            && self.security.pinned_fingerprint.is_none()
        {
            return Err(field_error(
                "security",
                "strict policy requires pinned_fingerprint",
            ));
        }
        match &self.transport {
            TransportConfig::WebSocket { tls: _, path } => {
                if !path.starts_with('/') {
                    return Err(field_error("transport.path", "must start with '/'"));
                }
            }
            TransportConfig::SshTunnel { jump_profile_id } => {
                if jump_profile_id.is_empty() {
                    return Err(field_error(
                        "transport.jump_profile_id",
                        "must not be empty",
                    ));
                }
            }
            TransportConfig::Tcp => {}
        }
        match &self.auth {
            AuthConfig::Password { secret_id }
            | AuthConfig::Key {
                private_key_secret_id: secret_id,
                ..
            } if secret_id.is_empty() => Err(field_error("auth", "secret id must not be empty")),
            _ => Ok(()),
        }
    }

    /// Serializes to the DB JSON columns.
    pub fn to_db_json(&self) -> (String, String, String, String) {
        let auth = serde_json::to_string(&self.auth).unwrap_or_default();
        let transport = serde_json::to_string(&self.transport).unwrap_or_default();
        let security = serde_json::to_string(&self.security).unwrap_or_default();
        let timeouts = serde_json::to_string(&self.timeouts).unwrap_or_default();
        (auth, transport, security, timeouts)
    }
}

pub(crate) fn field_error(field: &str, problem: &str) -> AppError {
    AppError::new(
        ErrorCode::ProfileInvalid,
        format!("invalid profile: {field}: {problem}"),
    )
    .with_fields(vec![app_errors::FieldError {
        field: field.to_string(),
        problem: problem.to_string(),
    }])
}

pub(crate) fn dns_valid(host: &str) -> bool {
    if host.len() > 253 || host.ends_with('.') {
        return false;
    }
    let host = host.strip_suffix('.').unwrap_or(host);
    host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    })
}

pub(crate) fn ipv6_valid(addr: &str) -> bool {
    // Enough for P1: use std's parser via tokio-free parse through std::net.
    addr.parse::<std::net::Ipv6Addr>().is_ok()
}

#[cfg(test)]
mod profile_tests {
    use super::*;

    fn base() -> ConnectionProfile {
        ConnectionProfile {
            id: "p1".into(),
            name: "Build server".into(),
            host: HostSpec::Dns("build.example.com".into()),
            port: 22,
            protocol: ProtocolType::Ssh,
            username: "deploy".into(),
            auth: AuthConfig::Password {
                secret_id: "s-1".into(),
            },
            transport: TransportConfig::Tcp,
            security: SecurityConfig::default(),
            timeouts: TimeoutConfig::default(),
        }
    }

    #[test]
    fn valid_profile_passes() {
        base().validate().unwrap();
    }

    #[test]
    fn host_parsing() {
        assert_eq!(
            HostSpec::parse("192.168.1.1").unwrap(),
            HostSpec::Ipv4("192.168.1.1".into())
        );
        assert_eq!(
            HostSpec::parse("::1").unwrap(),
            HostSpec::Ipv6("::1".into())
        );
        assert_eq!(
            HostSpec::parse("2001:DB8::1").unwrap(),
            HostSpec::Ipv6("2001:db8::1".into())
        );
        assert!(HostSpec::parse("my.host-1.example").is_ok());
        assert!(HostSpec::parse("").is_err());
        assert!(HostSpec::parse("256.1.1.1").is_err());
        assert!(HostSpec::parse("01.2.3.4").is_err());
        assert!(HostSpec::parse("-bad-.host").is_err());
    }

    #[test]
    fn name_bounds_rejected() {
        let mut p = base();
        p.name = "  ".into();
        assert!(p.validate().is_err());
        p.name = "x".repeat(101);
        assert!(p.validate().is_err());
    }

    #[test]
    fn timeout_ranges_rejected() {
        let mut p = base();
        p.timeouts.connect_ms = 999;
        assert!(p.validate().is_err());
        p.timeouts.connect_ms = 120_001;
        assert!(p.validate().is_err());
        p.timeouts.connect_ms = 15_000;
        p.timeouts.keepalive_interval_s = 3601;
        assert!(p.validate().is_err());
    }

    #[test]
    fn strict_policy_requires_pin() {
        let mut p = base();
        p.security.host_key_policy = HostKeyPolicy::Strict;
        assert!(p.validate().is_err());
        p.security.pinned_fingerprint = Some("aa:bb".into());
        p.validate().unwrap();
    }

    #[test]
    fn websocket_path_validated() {
        let mut p = base();
        p.transport = TransportConfig::WebSocket {
            tls: true,
            path: "novnc".into(),
        };
        assert!(p.validate().is_err());
        p.transport = TransportConfig::WebSocket {
            tls: true,
            path: "/websockify".into(),
        };
        p.validate().unwrap();
    }

    #[test]
    fn empty_secret_ids_rejected() {
        let mut p = base();
        p.auth = AuthConfig::Password {
            secret_id: "".into(),
        };
        assert!(p.validate().is_err());
        p.auth = AuthConfig::Key {
            private_key_secret_id: "".into(),
            passphrase_secret_id: None,
        };
        assert!(p.validate().is_err());
    }

    #[test]
    fn db_json_roundtrip() {
        let p = base();
        let (a, t, s, tm) = p.to_db_json();
        assert!(a.contains("password"));
        assert!(t.contains("tcp"));
        assert!(s.contains("tofu"));
        assert!(tm.contains("15000"));
        let proto = ProtocolType::from_tag("ssh").unwrap();
        assert_eq!(proto.tag(), "ssh");
        assert!(ProtocolType::from_tag("ftp").is_err());
    }
}
