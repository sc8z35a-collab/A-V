//! Error definitions shared across Rust desktop and Android UniFFI consumers.

use thiserror::Error;

/// Unified error type exported across Rust and Kotlin (UniFFI).
#[derive(Debug, Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum TunnelError {
    #[error("Invalid secret key: {0}")]
    InvalidSecretKey(String),

    #[error("Invalid endpoint ID: {0}")]
    InvalidEndpointId(String),

    #[error("Invalid relay URL: {0}")]
    InvalidRelayUrl(String),

    #[error("Invalid pairing ticket: {0}")]
    InvalidPairingTicket(String),

    #[error("Peer {0} is not in the trusted allowlist")]
    UnauthorizedPeer(String),

    #[error("Endpoint initialization failed: {0}")]
    EndpointBind(String),

    #[error("Connection failed: {0}")]
    ConnectionFailed(String),

    #[error("Local TCP loopback proxy failed: {0}")]
    LocalProxyFailed(String),

    #[error("Protocol error: {0}")]
    ProtocolError(String),

    #[error("Service state error: {0}")]
    InvalidState(String),

    #[error("I/O error: {0}")]
    Io(String),
}

impl From<std::io::Error> for TunnelError {
    fn from(value: std::io::Error) -> Self {
        Self::Io(value.to_string())
    }
}
