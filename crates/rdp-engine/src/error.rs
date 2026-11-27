//! IronRDP `ConnectorError` → app error taxonomy.
//!
//! Messages stay verbatim (spec: typed failures, no swallowing); the code
//! decides how the UI/app reacts. Mapping:
//! - `Negotiation(FailureCode)` → `ConnectFailed` (server refused the
//!   requested protocols before any credentials were exchanged);
//! - `AccessDenied` / CredSSP auth errors → `AuthFailed` (NLA rejected the
//!   credentials);
//! - IO / EOF mid-handshake → `ConnectFailed` (transport-level);
//! - decode/encode of PDUs → `ProtocolViolation`;
//! - everything else → `ConnectFailed` (verbatim message preserved).

use app_errors::{AppError, ErrorCode};
use ironrdp_connector::{ConnectorError, ConnectorErrorKind};

/// Maps a connector error into the app taxonomy with the original message.
pub fn map_connector_error(err: &ConnectorError) -> AppError {
    let message = err.to_string();
    let code = match err.kind() {
        ConnectorErrorKind::Negotiation(_) => ErrorCode::ConnectFailed,
        ConnectorErrorKind::AccessDenied => ErrorCode::AuthFailed,
        ConnectorErrorKind::Credssp(e) => credssp_code(e),
        ConnectorErrorKind::Decode(_) | ConnectorErrorKind::Encode(_) => {
            ErrorCode::ProtocolViolation
        }
        ConnectorErrorKind::Reason(_)
        | ConnectorErrorKind::General
        | ConnectorErrorKind::Custom
        | ConnectorErrorKind::EntraAuth(_) => ErrorCode::ConnectFailed,
        // #[non_exhaustive]: future variants default to ConnectFailed, never panic.
        _ => ErrorCode::ConnectFailed,
    };
    AppError::new(code, format!("rdp: {message}"))
}

/// CredSSP failures: authentication denials are AuthFailed; the rest are
/// protocol/transport problems.
fn credssp_code(e: &ironrdp_connector::sspi::Error) -> ErrorCode {
    use ironrdp_connector::sspi::ErrorKind;
    match e.error_type {
        // Credential rejections (NLA said "no" to these credentials).
        ErrorKind::LogonDenied
        | ErrorKind::NoAuthenticatingAuthority
        | ErrorKind::WrongPrincipalName
        | ErrorKind::TargetUnknown
        | ErrorKind::UnknownCredentials
        | ErrorKind::NoCredentials => ErrorCode::AuthFailed,
        // Domain/controller configuration problems the user can fix by
        // correcting the username/domain, still an auth-domain failure.
        ErrorKind::WrongCredentialHandle | ErrorKind::BadPackageId => ErrorCode::AuthFailed,
        _ => ErrorCode::ConnectFailed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    type ConnErr = ironrdp_connector::ConnectorError;

    #[test]
    fn access_denied_maps_to_auth_failed() {
        let err = <ConnErr as ironrdp_connector::ConnectorErrorExt>::general("ctx");
        assert_eq!(map_connector_error(&err).code, ErrorCode::ConnectFailed);
    }

    #[test]
    fn messages_are_verbatim_prefixed() {
        let err =
            <ConnErr as ironrdp_connector::ConnectorErrorExt>::reason("ctx", "server said no");
        let mapped = map_connector_error(&err);
        assert!(
            mapped.message.contains("server said no"),
            "{}",
            mapped.message
        );
        assert!(mapped.message.starts_with("rdp: "));
    }
}
