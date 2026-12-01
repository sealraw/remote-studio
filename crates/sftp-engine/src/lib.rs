//! sftp-engine: real SFTP protocol client over the SSH engine (P3-01).
//!
//! Per AR-2 this crate owns ONLY the SFTP protocol: it opens a dedicated
//! session channel on the parked `russh` handle, requests the `sftp`
//! subsystem, and wraps `russh_sftp::client::SftpSession`. No terminal
//! coupling, no operations policy, no transfer queue (those are
//! file-manager / transfer-engine).
//!
//! Server status codes map to typed `ErrorCode`s with the server's own
//! message preserved verbatim (never paraphrased, never swallowed).

use app_errors::{AppError, AppResult, ErrorCode};
use connection_manager::profile::ConnectionProfile;
use russh::client::Handle;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::StatusCode;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::Mutex;

use ssh_engine::SshHandler;

/// One live SFTP session for a profile.
#[derive(Clone)]
pub struct SftpSessionHandle {
    pub profile_id: String,
    session: Arc<SftpSession>,
}

impl SftpSessionHandle {
    /// The underlying protocol session (file-manager / transfer-engine
    /// call protocol operations through this — not through us).
    pub fn session(&self) -> &SftpSession {
        &self.session
    }

    /// Server-side canonical absolute path.
    pub async fn canonicalize(&self, path: &str) -> AppResult<String> {
        self.session
            .canonicalize(path)
            .await
            .map_err(map_status(format!("canonicalize {path}")))
    }
}

/// SFTP engine: opens SFTP subsystem sessions over parked SSH handles.
pub struct SftpEngine {
    open_sessions: Mutex<HashMap<String, SftpSessionHandle>>,
}

impl SftpEngine {
    pub fn new() -> Self {
        Self {
            open_sessions: Mutex::new(HashMap::new()),
        }
    }

    /// Opens an SFTP session for `profile_id` over a FRESH SSH connection
    /// (own channel set; does not steal the terminal's parked handle).
    /// Registers under the profile id; a second open for the same profile
    /// closes the previous one first.
    pub async fn open(
        &self,
        profile: &ConnectionProfile,
        db: app_db::Db,
        vault: Arc<credential_vault::Vault>,
    ) -> AppResult<SftpSessionHandle> {
        let mut open = self.open_sessions.lock().await;
        open.remove(&profile.id);

        let handle: Handle<SshHandler> =
            ssh_engine::SshEngine::dial_for_profile(profile, db, vault).await?;
        let channel = handle.channel_open_session().await.map_err(|e| {
            AppError::new(
                ErrorCode::ConnectFailed,
                format!("sftp channel open failed: {e}"),
            )
        })?;
        channel.request_subsystem(true, "sftp").await.map_err(|e| {
            AppError::new(
                ErrorCode::ConnectFailed,
                format!("sftp subsystem request failed: {e}"),
            )
        })?;
        let session = SftpSession::new(channel.into_stream()).await.map_err(|e| {
            AppError::new(
                ErrorCode::ConnectFailed,
                format!("sftp handshake failed: {e}"),
            )
        })?;

        let h = SftpSessionHandle {
            profile_id: profile.id.clone(),
            session: Arc::new(session),
        };
        open.insert(profile.id.clone(), h.clone());
        Ok(h)
    }

    /// The open session for a profile, if any.
    pub async fn get(&self, profile_id: &str) -> Option<SftpSessionHandle> {
        self.open_sessions.lock().await.get(profile_id).cloned()
    }

    /// Closes (and forgets) the session for a profile. Honest close: the
    /// protocol session is closed server-side too.
    pub async fn close(&self, profile_id: &str) -> AppResult<()> {
        if let Some(h) = self.open_sessions.lock().await.remove(profile_id) {
            h.session
                .close()
                .await
                .map_err(map_status(format!("close sftp for {profile_id}")))?;
        }
        Ok(())
    }
}

impl Default for SftpEngine {
    fn default() -> Self {
        Self::new()
    }
}

/// The one open-mode for (re)creating a remote file wholesale: create or
/// truncate, then write. Every "replace remote file" path shares this.
pub fn open_flags_create_write() -> russh_sftp::protocol::OpenFlags {
    russh_sftp::protocol::OpenFlags::CREATE
        | russh_sftp::protocol::OpenFlags::TRUNCATE
        | russh_sftp::protocol::OpenFlags::WRITE
}

/// Maps an russh-sftp client error to a typed AppError, preserving the
/// server's own message text.
pub fn map_status(context: String) -> impl Fn(russh_sftp::client::error::Error) -> AppError + Send {
    move |e: russh_sftp::client::error::Error| {
        let (code, server_msg) = match &e {
            russh_sftp::client::error::Error::Status(status) => (
                status_code_to_error(status.status_code),
                status.error_message.clone(),
            ),
            russh_sftp::client::error::Error::Timeout => (ErrorCode::Timeout, e.to_string()),
            other => (ErrorCode::SftpFailed, other.to_string()),
        };
        AppError::new(code, format!("{context}: {server_msg}"))
    }
}

fn status_code_to_error(sc: StatusCode) -> ErrorCode {
    match sc {
        StatusCode::NoSuchFile => ErrorCode::NotFound,
        StatusCode::PermissionDenied => ErrorCode::PermissionDenied,
        StatusCode::Ok | StatusCode::Eof => ErrorCode::SftpFailed, // success codes are errors here
        StatusCode::BadMessage | StatusCode::OpUnsupported => ErrorCode::ProtocolViolation,
        _ => ErrorCode::SftpFailed,
    }
}

/// Validates a remote path: absolute, no `..` components, non-empty.
/// SFTP is server-rooted; UI-level sandboxing is a per-profile option and
/// lives in file-manager, but traversal must never happen silently.
pub fn validate_remote_path(path: &str) -> AppResult<()> {
    if path.is_empty() {
        return Err(AppError::new(
            ErrorCode::InvalidInput,
            "remote path must not be empty",
        ));
    }
    if !path.starts_with('/') {
        return Err(AppError::new(
            ErrorCode::InvalidInput,
            format!("remote path must be absolute: {path}"),
        ));
    }
    for comp in path.split('/') {
        if comp == ".." {
            return Err(AppError::new(
                ErrorCode::InvalidInput,
                format!("remote path must not contain '..': {path}"),
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_relative_and_traversal() {
        assert!(validate_remote_path("").is_err());
        assert!(validate_remote_path("home/user").is_err());
        assert!(validate_remote_path("/a/../b").is_err());
        assert!(validate_remote_path("/a/b/..").is_err());
        assert!(validate_remote_path("/home/rstest").is_ok());
        assert!(validate_remote_path("/a/..normal").is_ok()); // '..normal' is a name, not traversal
    }
}
