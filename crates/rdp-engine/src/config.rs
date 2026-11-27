//! Connector configuration from a real profile + vault secrets.
//!
//! `from_profile` resolves `AuthConfig::Password { secret_id }` through the
//! vault (NLA password) — plaintext exists only inside this call frame and
//! inside IronRDP's connector state, never persisted or logged.

use app_errors::{AppError, AppResult, ErrorCode};
use connection_manager::profile::{AuthConfig, ConnectionProfile};
use credential_vault::Vault;
use secrecy::ExposeSecret as _;

/// Requested desktop geometry (initial; server may resize).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DesktopSize {
    pub width: u16,
    pub height: u16,
}

/// Domain for NLA (RDP username may carry `DOMAIN\user`; kept separate so
/// the UI can prompt correctly).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Credentials {
    pub username: String,
    pub password: String,
    pub domain: Option<String>,
}

/// Everything the IronRDP connector needs, resolved from real inputs.
#[derive(Debug, Clone)]
pub struct ConnectorConfig {
    /// NLA credentials (empty password allowed only for AuthConfig::None).
    pub credentials: Credentials,
    /// Client DPI-independent desktop size request.
    pub desktop_size: DesktopSize,
    /// Client display name sent to the server (device name column).
    pub client_name: String,
    /// Connect timeout in ms (from the profile).
    pub connect_ms: u32,
    /// Optional clipboard (CLIPRDR static channel) text-exchange bridge.
    /// `Some` → the engine attaches `CliprdrClient` before `connect_begin`
    /// (GCC advertises the channel); `None` → session without clipboard
    /// (P5-03 behavior). Clone copies the handle (Arc), never the text.
    pub cliprdr: Option<crate::cliprdr::ClipTextHandle>,
}

impl ConnectorConfig {
    /// Builds the connector config from a profile, resolving the NLA
    /// password from the vault when the profile stores one.
    ///
    /// `Rdp` username conventions: `DOMAIN\user` splits at the first `\`
    /// (Windows-style); `user@REALM` stays whole (UPN-style, domain None).
    pub fn from_profile(profile: &ConnectionProfile, vault: &Vault) -> AppResult<Self> {
        if profile.protocol != connection_manager::profile::ProtocolType::Rdp {
            return Err(AppError::new(
                ErrorCode::InvalidInput,
                format!("profile protocol is {:?}, not rdp", profile.protocol),
            ));
        }

        let (username, domain) = split_username(&profile.username);
        let password = match &profile.auth {
            AuthConfig::Password { secret_id } => {
                let secret = vault.retrieve(secret_id)?;
                String::from_utf8_lossy(secret.expose_secret())
                    .trim()
                    .to_string()
            }
            AuthConfig::None => String::new(),
            other => {
                return Err(AppError::new(
                    ErrorCode::InvalidInput,
                    format!("auth config {other:?} is not supported for RDP NLA"),
                ));
            }
        };

        Ok(Self {
            credentials: Credentials {
                username,
                password,
                domain,
            },
            desktop_size: DesktopSize {
                width: 1280,
                height: 1024,
            },
            client_name: "remote-studio".to_string(),
            connect_ms: profile.timeouts.connect_ms.max(1) as u64 as u32,
            cliprdr: None, // opt-in: core injects ClipTextHandle for clipboard sessions
        })
    }
}

/// Splits `DOMAIN\user` into (user, Some(domain)); `user@UPN` stays whole.
fn split_username(raw: &str) -> (String, Option<String>) {
    let raw = raw.trim();
    if let Some((domain, user)) = raw.split_once('\\') {
        if !domain.is_empty() && !user.is_empty() {
            return (user.to_string(), Some(domain.to_string()));
        }
    }
    (raw.to_string(), None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use connection_manager::profile::{
        AuthConfig, ConnectionProfile, HostSpec, ProtocolType, SecurityConfig, TimeoutConfig,
        TransportConfig,
    };

    fn profile(protocol: ProtocolType, username: &str, auth: AuthConfig) -> ConnectionProfile {
        ConnectionProfile::new(
            "test-profile-id".to_string(),
            "test".to_string(),
            HostSpec::parse("127.0.0.1").unwrap(),
            3389,
            protocol,
            username.to_string(),
            auth,
            TransportConfig::Tcp,
            SecurityConfig::default(),
            TimeoutConfig::default(),
        )
        .unwrap()
    }

    #[test]
    fn rejects_non_rdp_profile() {
        let p = profile(ProtocolType::Vnc, "user", AuthConfig::None);
        let err = ConnectorConfig::from_profile(&p, &test_vault()).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert!(err.message.contains("not rdp"));
    }

    #[test]
    fn splits_domain_user() {
        assert_eq!(
            split_username("CORP\\alice"),
            ("alice".to_string(), Some("CORP".to_string()))
        );
        assert_eq!(
            split_username("alice@CORP.EXAMPLE"),
            ("alice@CORP.EXAMPLE".to_string(), None)
        );
        assert_eq!(split_username("alice"), ("alice".to_string(), None));
        // Degenerate `\\` / `\alice` forms stay whole (never silent data loss).
        assert_eq!(split_username("\\alice"), ("\\alice".to_string(), None));
    }

    #[test]
    fn resolves_password_from_vault_and_splits_domain() {
        let vault = test_vault();
        let sid = vault
            .store("rdp", "test", b"s3cret-pw")
            .expect("store secret");
        let p = profile(
            ProtocolType::Rdp,
            "CORP\\alice",
            AuthConfig::Password { secret_id: sid },
        );
        let cfg = ConnectorConfig::from_profile(&p, &vault).expect("config");
        assert_eq!(cfg.credentials.username, "alice");
        assert_eq!(cfg.credentials.domain.as_deref(), Some("CORP"));
        assert_eq!(cfg.credentials.password, "s3cret-pw");
        assert!(cfg.connect_ms >= 1);
    }

    #[test]
    fn unsupported_auth_is_typed_error() {
        let vault = test_vault();
        let p = profile(ProtocolType::Rdp, "alice", AuthConfig::Agent);
        let err = ConnectorConfig::from_profile(&p, &vault).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert!(err.message.contains("not supported for RDP"));
    }

    /// A real unlocked vault over an in-memory DB (soft test provider only).
    fn test_vault() -> Vault {
        let vault = Vault::new(
            app_db::Db::open_in_memory().unwrap(),
            app_events::EventBus::new(),
        );
        vault
            .create(&credential_vault::provider::SoftKeyProvider::new_random())
            .expect("create vault");
        vault
    }
}
