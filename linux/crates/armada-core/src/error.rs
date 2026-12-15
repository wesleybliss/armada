use thiserror::Error;

#[derive(Debug, Error)]
pub enum ArmadaError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("Protocol error: {0}")]
    Protocol(String),

    #[error("Crypto/Identity error: {0}")]
    Crypto(String),

    #[error("TLS error: {0}")]
    Tls(String),

    #[error("Security error ({code}): {message}")]
    Security { code: String, message: String },

    #[error("Device not found: {0}")]
    DeviceNotFound(String),

    #[error("Device not connected: {0}")]
    NotConnected(String),

    #[error("Device not paired: {0}")]
    NotPaired(String),

    #[error("Invalid state: {0}")]
    InvalidState(String),

    #[error("Transfer error: {0}")]
    Transfer(String),

    #[error("Storage error: {0}")]
    Storage(String),

    #[error("Transfer cancelled")]
    Cancelled,
}

pub type Result<T> = std::result::Result<T, ArmadaError>;
