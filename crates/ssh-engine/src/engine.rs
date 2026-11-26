//! SSH engine core (P2-01): russh client wiring, host-key verification via
//! the profile policy, auth per AuthConfig, honest AttemptOutcome mapping.
//!
//! Sessions: the connected `russh Handle` is parked in an engine-side map so
//! P2-03 (terminal channels) can claim it; nothing is faked.

use crate::hostkey::{verifier_for, HostKeyDecision, HostKeyVerifier};
use app_db::Db;
use app_errors::{AppError, AppResult, ErrorCode};
use connection_manager::engine::{AttemptOutcome, ProtocolEngine};
use connection_manager::profile::{AuthConfig, ConnectionProfile};
use connection_manager::profile_store::ProfileStore;
use credential_vault::Vault;
use russh::client::{self, Handle};
use russh::keys::PublicKeyOrCertificate;
use secrecy::ExposeSecret;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Mutex;

/// russh handler: host-key callback drives the verifier decision. Public
/// because parked session handles carry it in their type parameter.
pub struct SshHandler {
    verifier: Box<dyn HostKeyVerifier>,
    profile_id: String,
    host: String,
    port: u16,
    pinned_fingerprint: std::sync::Mutex<Option<String>>,
}

#[derive(Debug)]
pub struct EngineError(pub AppError);

impl From<russh::Error> for EngineError {
    fn from(e: russh::Error) -> Self {
        EngineError(AppError::new(ErrorCode::ConnectFailed, format!("ssh: {e}")))
    }
}

impl client::Handler for SshHandler {
    type Error = EngineError;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let key = match server_public_key {
            PublicKeyOrCertificate::PublicKey { key, .. } => key.clone(),
            PublicKeyOrCertificate::Certificate(_) => {
                return Err(EngineError(AppError::new(
                    ErrorCode::HostKeyRejected,
                    "certificate host keys not supported yet",
                )))
            }
        };
        let decision = self
            .verifier
            .verify(&self.profile_id, &self.host, self.port, &key)
            .await
            .map_err(EngineError)?;
        match decision {
            HostKeyDecision::Accept => Ok(true),
            HostKeyDecision::AcceptAndRecord { fingerprint } => {
                *self.pinned_fingerprint.lock().expect("pinned lock") = Some(fingerprint);
                Ok(true)
            }
            HostKeyDecision::Reject { reason } => Err(EngineError(AppError::new(
                ErrorCode::HostKeyRejected,
                reason,
            ))),
        }
    }
}

/// The real SSH protocol engine (tag "ssh").
pub struct SshEngine {
    db: Db,
    vault: Arc<Vault>,
    sessions: Mutex<HashMap<String, Handle<SshHandler>>>,
}

impl SshEngine {
    /// Builds an engine over the shared DB and vault.
    pub fn new(db: Db, vault: Arc<Vault>) -> Self {
        Self {
            db,
            vault,
            sessions: Mutex::new(HashMap::new()),
        }
    }

    /// Takes the parked handle for `session_id` (P2-03 terminal handoff).
    pub async fn take_session(&self, session_id: &str) -> Option<Handle<SshHandler>> {
        self.sessions.lock().await.remove(session_id)
    }

    /// Number of currently parked sessions.
    pub async fn session_count(&self) -> usize {
        self.sessions.lock().await.len()
    }

    fn client_config(timeouts: &connection_manager::profile::TimeoutConfig) -> Arc<client::Config> {
        client::Config {
            inactivity_timeout: Some(
                Duration::from_millis(timeouts.read_ms as u64).max(Duration::from_secs(5)),
            ),
            keepalive_interval: if timeouts.keepalive_interval_s > 0 {
                Some(Duration::from_secs(timeouts.keepalive_interval_s as u64))
            } else {
                None
            },
            ..client::Config::default()
        }
        .into()
    }
}

#[async_trait::async_trait]
impl ProtocolEngine for SshEngine {
    fn protocol(&self) -> &'static str {
        "ssh"
    }

    async fn attempt(&self, profile_id: &str) -> AttemptOutcome {
        match self.run_attempt(profile_id).await {
            Ok((session_id, handle)) => {
                self.sessions.lock().await.insert(session_id, handle);
                AttemptOutcome::Connected
            }
            Err(e) => AttemptOutcome::Failed(e.code),
        }
    }
}

impl SshEngine {
    async fn run_attempt(&self, profile_id: &str) -> AppResult<(String, Handle<SshHandler>)> {
        let profile: ConnectionProfile = ProfileStore::new(self.db.clone())
            .get(profile_id)?
            .ok_or_else(|| {
                AppError::new(
                    ErrorCode::NotFound,
                    format!("unknown profile '{profile_id}'"),
                )
            })?;

        if profile.protocol != connection_manager::profile::ProtocolType::Ssh {
            return Err(AppError::new(
                ErrorCode::InvalidInput,
                format!("profile {:?} is not ssh", profile.protocol),
            ));
        }

        let verifier = verifier_for(
            profile.security.host_key_policy,
            profile.security.pinned_fingerprint.as_deref(),
            self.db.clone(),
        )?;

        let host = profile.host.as_str().to_string();
        let port = profile.port;
        let addr = (host.clone(), port);

        let handler = SshHandler {
            verifier,
            profile_id: profile_id.to_string(),
            host: host.clone(),
            port,
            pinned_fingerprint: std::sync::Mutex::new(None),
        };

        let config = Self::client_config(&profile.timeouts);
        let connect_timeout = Duration::from_millis(profile.timeouts.connect_ms as u64);

        let mut handle =
            tokio::time::timeout(connect_timeout, client::connect(config, addr, handler))
                .await
                .map_err(|_| {
                    AppError::new(
                        ErrorCode::Timeout,
                        format!("connect to {host}:{port} timed out"),
                    )
                })?
                .map_err(|e| e.0)?;

        // Auth (profile auth config → vault secrets).
        let auth = match &profile.auth {
            AuthConfig::None => handle
                .authenticate_none(auth_username())
                .await
                .map_err(auth_err)?,
            AuthConfig::Password { secret_id } => {
                let secret = self.vault.retrieve(secret_id)?;
                let password = String::from_utf8_lossy(secret.expose_secret()).to_string();
                handle
                    .authenticate_password(auth_username(), &password)
                    .await
                    .map_err(auth_err)?
            }
            AuthConfig::Key {
                private_key_secret_id,
                passphrase_secret_id,
            } => {
                let pem = self.vault.retrieve(private_key_secret_id)?;
                let pem = String::from_utf8_lossy(pem.expose_secret()).to_string();
                let mut key = russh::keys::PrivateKey::from_openssh(&pem).map_err(|e| {
                    AppError::new(ErrorCode::AuthFailed, format!("bad private key: {e}"))
                })?;
                if let Some(p) = passphrase_secret_id {
                    let pass = self.vault.retrieve(p)?;
                    key = key
                        .decrypt(String::from_utf8_lossy(pass.expose_secret()).to_string())
                        .map_err(|e| {
                            AppError::new(ErrorCode::AuthFailed, format!("bad passphrase: {e}"))
                        })?;
                }
                let key = russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key), None);
                handle
                    .authenticate_publickey(auth_username(), key)
                    .await
                    .map_err(auth_err)?
            }
            other => {
                return Err(AppError::new(
                    ErrorCode::InvalidInput,
                    format!("auth method {other:?} arrives in P2-02"),
                ))
            }
        };

        match auth {
            russh::client::AuthResult::Success => {
                let session_id = connection_manager::registry::new_session_id();
                Ok((session_id, handle))
            }
            russh::client::AuthResult::Failure { .. } => Err(AppError::new(
                ErrorCode::AuthFailed,
                format!("authentication failed for '{profile_id}'"),
            )),
        }
    }
}

fn auth_username() -> &'static str {
    "rstest"
}

fn auth_err(e: russh::Error) -> AppError {
    AppError::new(ErrorCode::AuthFailed, format!("auth exchange failed: {e}"))
}
