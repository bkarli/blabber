//! Error type crossing the FFI boundary. Mirrors how the Tauri layer turns
//! every `anyhow`/internal error into a user-facing `String`.

/// A single-message error. `flat_error` tells UniFFI to represent it on the
/// Swift side using its `Display` output (one message string), matching the
/// `Result<_, String>` shape the Vue frontend consumes today.
#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum BlabberError {
    #[error("{0}")]
    Message(String),
}

impl From<anyhow::Error> for BlabberError {
    fn from(e: anyhow::Error) -> Self {
        // `{:#}` includes the full `anyhow` context chain, like `stringify_err`.
        BlabberError::Message(format!("{e:#}"))
    }
}

impl From<String> for BlabberError {
    fn from(s: String) -> Self {
        BlabberError::Message(s)
    }
}

impl From<&str> for BlabberError {
    fn from(s: &str) -> Self {
        BlabberError::Message(s.to_string())
    }
}

pub type FfiResult<T> = Result<T, BlabberError>;
