//! Key-management error type for `ssh-engine::keys`.

/// Error carrying a human-readable reason; wraps any ssh-key/russh failure.
#[derive(Debug)]
pub struct KeysError(pub String);

impl std::fmt::Display for KeysError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for KeysError {}

pub type KeysResult<T> = Result<T, KeysError>;
