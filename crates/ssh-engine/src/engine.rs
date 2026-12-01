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
    /// Server-initiated `forwarded-tcpip` channels (remote forward `-R`).
    /// The russh default handler accepts and DROPS them; every handler built
    /// after P6-01 carries a queue so `open_remote_forward` can drain it.
    forwarded: Option<tokio::sync::mpsc::UnboundedSender<russh::Channel<russh::client::Msg>>>,
}

impl SshHandler {
    pub(crate) fn new(
        verifier: Box<dyn HostKeyVerifier>,
        profile_id: String,
        host: String,
        port: u16,
    ) -> Self {
        Self {
            verifier,
            profile_id,
            host,
            port,
            pinned_fingerprint: std::sync::Mutex::new(None),
            forwarded: None,
        }
    }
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

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<russh::client::Msg>,
        _connected_address: &str,
        _connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: russh::client::ChannelOpenHandle,
        _session: &mut russh::client::Session,
    ) -> Result<(), Self::Error> {
        // Accept on the wire, then queue for the remote-forward drain.
        reply.accept().await;
        if let Some(tx) = &self.forwarded {
            let _ = tx.send(channel);
        }
        Ok(())
    }
}

/// The real SSH protocol engine (tag "ssh").
pub struct SshEngine {
    db: Db,
    vault: Arc<Vault>,
    sessions: Mutex<HashMap<String, Handle<SshHandler>>>,
    /// M28: caller-supplied timeout overrides resolved before each dial
    /// (session defaults). `None` = profile values are authoritative.
    timeout_overrides:
        std::sync::Mutex<HashMap<String, connection_manager::profile::TimeoutConfig>>,
}

impl SshEngine {
    /// Builds an engine over the shared DB and vault.
    pub fn new(db: Db, vault: Arc<Vault>) -> Self {
        Self {
            db,
            vault,
            sessions: Mutex::new(HashMap::new()),
            timeout_overrides: std::sync::Mutex::new(HashMap::new()),
        }
    }

    /// M28: installs the timeout overrides the next dial of `profile_id`
    /// must use (session defaults resolved by the caller over the profile).
    /// One-shot: `run_attempt` consumes and clears the entry.
    pub fn arm_timeout_override(
        &self,
        profile_id: &str,
        timeouts: connection_manager::profile::TimeoutConfig,
    ) {
        self.timeout_overrides
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(profile_id.to_string(), timeouts);
    }

    /// Takes the parked handle for `session_id` (P2-03 terminal handoff).
    pub async fn take_session(&self, session_id: &str) -> Option<Handle<SshHandler>> {
        self.sessions.lock().await.remove(session_id)
    }

    /// Number of currently parked sessions.
    pub async fn session_count(&self) -> usize {
        self.sessions.lock().await.len()
    }

    /// Ids of currently parked sessions (P2-03 terminal handoff needs the
    /// id `attempt()` generated; it is not returned to the caller today).
    pub async fn session_ids(&self) -> Vec<String> {
        self.sessions.lock().await.keys().cloned().collect()
    }

    /// Claims the handle parked for `profile_id` (P2-04 terminal service:
    /// `ConnectionManager::connect` drives the engine per profile, so the
    /// parked key is the profile id, not the manager's own session id).
    pub async fn take_session_for_profile(&self, profile_id: &str) -> Option<Handle<SshHandler>> {
        self.take_session(profile_id).await
    }

    pub(crate) fn client_config(
        timeouts: &connection_manager::profile::TimeoutConfig,
    ) -> Arc<client::Config> {
        client::Config {
            // read_ms=0 means "no read deadline" (profile.rs default): a
            // parked handle must survive idle gaps between polls instead of
            // being torn down after 5 s. Liveness is still guarded by the
            // keepalive (interval + keepalive_max) — a dead peer drops
            // within ~3 missed keepalives.
            inactivity_timeout: if timeouts.read_ms == 0 {
                None
            } else {
                Some(Duration::from_millis(timeouts.read_ms as u64))
            },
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
            Ok((_session_id, handle)) => {
                // Park under the profile id: ConnectionManager::connect keys
                // everything (registry, lifecycle, UI) by profile, so the
                // P2-04 terminal service claims the handle per profile.
                self.sessions
                    .lock()
                    .await
                    .insert(profile_id.to_string(), handle);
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

        // M28: consume a caller-armed override (session defaults) before
        // falling back to the profile's own timeouts.
        let timeouts = self
            .timeout_overrides
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(profile_id)
            .unwrap_or_else(|| profile.timeouts.clone());
        let handle = Self::dial_for_profile_with_timeouts(
            &profile,
            self.db.clone(),
            self.vault.clone(),
            &timeouts,
        )
        .await?;
        let session_id = connection_manager::registry::new_session_id();
        Ok((session_id, handle))
    }

    /// Connects + authenticates a fresh SSH connection for `profile`
    /// WITHOUT parking it (P3-01 SFTP opens its own channel set per AR-2).
    pub async fn dial_for_profile(
        profile: &ConnectionProfile,
        db: app_db::Db,
        vault: Arc<Vault>,
    ) -> AppResult<Handle<SshHandler>> {
        Self::dial_for_profile_with_timeouts(profile, db, vault, &profile.timeouts).await
    }

    /// `dial_for_profile` with caller-resolved timeouts (M28 session
    /// defaults: settings override profile fields before dialing).
    pub async fn dial_for_profile_with_timeouts(
        profile: &ConnectionProfile,
        db: app_db::Db,
        vault: Arc<Vault>,
        timeouts: &connection_manager::profile::TimeoutConfig,
    ) -> AppResult<Handle<SshHandler>> {
        Self::dial_inner(profile, db, vault, None, timeouts).await
    }

    /// `dial_for_profile` variant that arms the `forwarded-tcpip` queue
    /// (remote forward `-R`): pass `Some(tx)` and `server_channel_open_-
    /// forwarded_tcpip` delivers server-opened channels into it.
    pub async fn dial_for_profile_with_queue(
        profile: &ConnectionProfile,
        db: app_db::Db,
        vault: Arc<Vault>,
        forward_queue: Option<
            tokio::sync::mpsc::UnboundedSender<russh::Channel<russh::client::Msg>>,
        >,
    ) -> AppResult<Handle<SshHandler>> {
        Self::dial_inner(profile, db, vault, forward_queue, &profile.timeouts).await
    }

    async fn dial_inner(
        profile: &ConnectionProfile,
        db: app_db::Db,
        vault: Arc<Vault>,
        forward_queue: Option<
            tokio::sync::mpsc::UnboundedSender<russh::Channel<russh::client::Msg>>,
        >,
        timeouts: &connection_manager::profile::TimeoutConfig,
    ) -> AppResult<Handle<SshHandler>> {
        if profile.protocol != connection_manager::profile::ProtocolType::Ssh {
            return Err(AppError::new(
                ErrorCode::InvalidInput,
                format!("profile {:?} is not ssh", profile.protocol),
            ));
        }

        let verifier = verifier_for(
            profile.security.host_key_policy,
            profile.security.pinned_fingerprint.as_deref(),
            db.clone(),
        )?;

        let host = profile.host.as_str().to_string();
        let port = profile.port;
        let addr = (host.clone(), port);

        let handler = SshHandler {
            verifier,
            profile_id: profile.id.clone(),
            host: host.clone(),
            port,
            pinned_fingerprint: std::sync::Mutex::new(None),
            forwarded: forward_queue,
        };

        let config = Self::client_config(timeouts);
        let connect_timeout = Duration::from_millis(timeouts.connect_ms as u64);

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

        // Auth (profile username + auth config → vault secrets / agent).
        // M28: an explicit `connections.handshake_timeout_ms` budgets the
        // auth phase separately; without it auth rides on no extra deadline
        // (the TCP connect deadline above already bounded the handshake).
        match timeouts.handshake_ms {
            Some(ms) => tokio::time::timeout(
                Duration::from_millis(ms),
                authenticate(&mut handle, profile, &vault),
            )
            .await
            .map_err(|_| {
                AppError::new(
                    ErrorCode::Timeout,
                    format!("auth to {host}:{port} timed out"),
                )
            })??,
            None => authenticate(&mut handle, profile, &vault).await?,
        }

        Ok(handle)
    }
}

/// Runs the profile's auth config against an established (host-key-verified)
/// session. Shared by `dial_for_profile*` and the jump chain (P6-01).
pub(crate) async fn authenticate(
    handle: &mut Handle<SshHandler>,
    profile: &ConnectionProfile,
    vault: &Arc<Vault>,
) -> AppResult<()> {
    let username = profile.username.as_str();
    let auth = match &profile.auth {
        AuthConfig::None => handle.authenticate_none(username).await.map_err(auth_err)?,
        AuthConfig::KeyboardInteractive { password_secret_id } => {
            let secret = vault.retrieve(password_secret_id)?;
            let password = String::from_utf8_lossy(secret.expose_secret()).to_string();
            authenticate_kbd_interactive(handle, username, &password)
                .await
                .map_err(auth_err)?
        }
        AuthConfig::Agent => {
            let mut agent = russh::keys::agent::client::AgentClient::connect_env()
                .await
                .map_err(|e| {
                    AppError::new(
                        ErrorCode::InvalidInput,
                        format!("no ssh agent reachable: {e}"),
                    )
                })?;
            let identities = agent.request_identities().await.map_err(|e| {
                AppError::new(
                    ErrorCode::InvalidInput,
                    format!("agent identity listing failed: {e}"),
                )
            })?;
            if identities.is_empty() {
                return Err(AppError::new(
                    ErrorCode::AuthFailed,
                    "ssh agent holds no identities".to_string(),
                ));
            }
            let mut last = AppError::new(
                ErrorCode::AuthFailed,
                "ssh agent refused every identity".to_string(),
            );
            let mut ok = false;
            for identity in identities {
                let key = identity.public_key().into_owned();
                match handle
                    .authenticate_publickey_with(username, key, None, &mut agent)
                    .await
                {
                    Ok(russh::client::AuthResult::Success) => {
                        ok = true;
                        break;
                    }
                    Ok(russh::client::AuthResult::Failure { .. }) => continue,
                    Err(e) => {
                        last =
                            AppError::new(ErrorCode::AuthFailed, format!("agent sign failed: {e}"));
                    }
                }
            }
            if !ok {
                return Err(last);
            }
            russh::client::AuthResult::Success
        }
        AuthConfig::Password { secret_id } => {
            let secret = vault.retrieve(secret_id)?;
            let password = String::from_utf8_lossy(secret.expose_secret()).to_string();
            handle
                .authenticate_password(username, &password)
                .await
                .map_err(auth_err)?
        }
        AuthConfig::Key {
            private_key_secret_id,
            passphrase_secret_id,
        } => {
            let key = crate::keys::load_from_vault(
                vault,
                private_key_secret_id,
                passphrase_secret_id.as_deref(),
            )
            .map_err(|e| AppError::new(ErrorCode::AuthFailed, format!("bad private key: {e}")))?;
            let key = russh::keys::PrivateKeyWithHashAlg::new(Arc::new(key), None);
            handle
                .authenticate_publickey(username, key)
                .await
                .map_err(auth_err)?
        }
    };

    match auth {
        russh::client::AuthResult::Success => Ok(()),
        russh::client::AuthResult::Failure { .. } => Err(AppError::new(
            ErrorCode::AuthFailed,
            format!("authentication failed for '{}'", profile.id),
        )),
    }
}

/// Drives the real RFC 4251 keyboard-interactive exchange: start, then
/// answer every info-request with the vault password on each non-echo
/// prompt (empty echo prompts get an empty answer). Bounded at 8 rounds
/// to avoid runaway server loops.
async fn authenticate_kbd_interactive(
    handle: &mut Handle<SshHandler>,
    username: &str,
    password: &str,
) -> Result<russh::client::AuthResult, russh::Error> {
    let mut response = handle
        .authenticate_keyboard_interactive_start(username, None)
        .await?;
    for _ in 0..8 {
        match response {
            russh::client::KeyboardInteractiveAuthResponse::Success => {
                return Ok(russh::client::AuthResult::Success);
            }
            russh::client::KeyboardInteractiveAuthResponse::Failure { .. } => {
                return Ok(russh::client::AuthResult::Failure {
                    remaining_methods: russh::MethodSet::empty(),
                    partial_success: false,
                });
            }
            russh::client::KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                let responses = prompts
                    .iter()
                    .map(|p| {
                        if p.echo {
                            String::new()
                        } else {
                            password.to_string()
                        }
                    })
                    .collect();
                response = handle
                    .authenticate_keyboard_interactive_respond(responses)
                    .await?;
            }
        }
    }
    Ok(russh::client::AuthResult::Failure {
        remaining_methods: russh::MethodSet::empty(),
        partial_success: false,
    })
}

fn auth_err(e: russh::Error) -> AppError {
    AppError::new(ErrorCode::AuthFailed, format!("auth exchange failed: {e}"))
}
