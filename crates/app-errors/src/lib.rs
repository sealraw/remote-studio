//! Shared error taxonomy for Remote Studio.
//!
//! Every crate maps external/library errors into [`AppError`] variants; library
//! types never cross crate boundaries. All variants are serializable so the JNI
//! bridge can surface typed errors to the UI.

use serde::{Deserialize, Serialize};

/// Stable machine-readable error codes surfaced to UI/log consumers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub enum ErrorCode {
    /// Generic failure without a more specific code.
    Internal,
    /// Invalid input/configuration supplied by user or bridge.
    InvalidInput,
    /// Requested entity does not exist.
    NotFound,
    /// Entity already exists.
    AlreadyExists,
    /// Vault is locked; unlock required before proceeding.
    VaultLocked,
    /// Vault master key check failed (wrong passphrase or wrong provider).
    VaultKeyCheckFailed,
    /// Vault ciphertext failed authentication (tamper or corruption).
    VaultIntegrity,
    /// Profile validation failed; payload carries per-field messages.
    ProfileInvalid,
    /// Connection attempt failed during transport establishment.
    ConnectFailed,
    /// Authentication against the remote failed.
    AuthFailed,
    /// Remote host key was rejected (unknown/mismatch per policy).
    HostKeyRejected,
    /// The operation timed out.
    Timeout,
    /// Operation was cancelled by request.
    Cancelled,
    /// Connection lost after being established.
    ConnectionLost,
    /// Protocol violation or unparseable data from remote.
    ProtocolViolation,
    /// Local database error.
    Database,
    /// Session concurrency limit reached.
    SessionLimit,
    /// Illegal connection-lifecycle transition attempted.
    IllegalTransition,
    /// Settings value failed validation.
    SettingsInvalid,
    /// Resource limit reached (sessions, queue capacity, …).
    ResourceLimit,
    /// Remote refused the operation (SFTP permission denied, server ACL).
    PermissionDenied,
    /// SFTP/remote file operation failed server-side (status Failure et al).
    SftpFailed,
    /// Feature requested but not implemented (honest unsupported signal).
    NotImplemented,
}

/// Typed application error carrying a stable code and user-facing message.
#[derive(Debug, Clone, Serialize, Deserialize, thiserror::Error)]
#[error("{code:?}: {message}")]
pub struct AppError {
    /// Stable machine-readable code.
    pub code: ErrorCode,
    /// Human-readable message (safe to display; never contains secrets).
    pub message: String,
    /// Optional remediation hint for UI.
    pub remediation: Option<String>,
    /// Optional per-field validation failures (e.g. `ProfileInvalid`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fields: Option<Vec<FieldError>>,
}

/// Per-field validation failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldError {
    /// Field identifier (e.g. `"host"`, `"timeouts.connect_ms"`).
    pub field: String,
    /// Human-readable problem.
    pub problem: String,
}

impl AppError {
    /// Constructs an error with a code and message, no extras.
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            remediation: None,
            fields: None,
        }
    }

    /// Attaches a remediation hint.
    pub fn with_remediation(mut self, hint: impl Into<String>) -> Self {
        self.remediation = Some(hint.into());
        self
    }

    /// Attaches per-field validation failures (replaces any existing set).
    pub fn with_fields(mut self, fields: Vec<FieldError>) -> Self {
        self.fields = Some(fields);
        self
    }

    /// Convenience constructor for validation errors with fields.
    pub fn invalid(fields: Vec<FieldError>) -> Self {
        let message = if fields.is_empty() {
            "validation failed".to_string()
        } else {
            format!("validation failed: {} field(s)", fields.len())
        };
        Self {
            code: ErrorCode::ProfileInvalid,
            message,
            remediation: None,
            fields: Some(fields),
        }
    }
}

impl PartialEq for AppError {
    fn eq(&self, other: &Self) -> bool {
        self.code == other.code
            && self.message == other.message
            && self.remediation == other.remediation
            && self.fields == other.fields
    }
}

/// Result alias used across Remote Studio crates.
pub type AppResult<T> = Result<T, AppError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn serializes_and_roundtrips() {
        let e = AppError::new(ErrorCode::VaultLocked, "vault is locked")
            .with_remediation("unlock the vault");
        let json = serde_json::to_string(&e).unwrap();
        assert!(json.contains("VaultLocked"));
        let back: AppError = serde_json::from_str(&json).unwrap();
        assert_eq!(back, e);
        assert_eq!(back.remediation.as_deref(), Some("unlock the vault"));
    }

    #[test]
    fn validation_error_carries_fields() {
        let e = AppError::invalid(vec![
            FieldError {
                field: "host".into(),
                problem: "empty".into(),
            },
            FieldError {
                field: "port".into(),
                problem: "0 is invalid".into(),
            },
        ]);
        assert_eq!(e.code, ErrorCode::ProfileInvalid);
        let fields = e.fields.as_ref().unwrap();
        assert_eq!(fields.len(), 2);
        assert_eq!(fields[0].field, "host");
    }

    #[test]
    fn display_is_human_readable_without_secrets_context() {
        let e = AppError::new(ErrorCode::AuthFailed, "authentication failed for user bob");
        assert_eq!(
            e.to_string(),
            "AuthFailed: authentication failed for user bob"
        );
    }
}
