//! Device cryptographic identity (Ed25519 / iroh SecretKey) and transport policy configuration.

use iroh::{EndpointId, SecretKey};
use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::error::TunnelError;

/// Controls how iroh establishes network paths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum TransportPolicy {
    /// Strict non-admin mode (recommended default on Windows 11 standard user accounts).
    /// Removes all IP UDP listening sockets (`clear_ip_transports()`) and routes exclusively
    /// over outbound TLS 443 relay connections so Windows Defender Firewall never triggers a UAC prompt.
    StrictRelayOnly,
    /// Attempts direct QUIC UDP hole-punching for ultra-low latency with automatic relay fallback.
    AutoP2p,
}

impl Default for TransportPolicy {
    fn default() -> Self {
        Self::StrictRelayOnly
    }
}

/// Cryptographic identity backed by an iroh Ed25519 secret key.
#[derive(Clone)]
pub struct DeviceIdentity {
    secret_key: SecretKey,
}

impl std::fmt::Debug for DeviceIdentity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceIdentity")
            .field("endpoint_id", &self.endpoint_id_string())
            .field("secret_key", &"[REDACTED]")
            .finish()
    }
}

impl DeviceIdentity {
    /// Generates a brand new random Ed25519 identity.
    pub fn generate() -> Self {
        Self {
            secret_key: SecretKey::generate(),
        }
    }

    /// Parses a 64-character hex-encoded 32-byte Ed25519 secret key.
    pub fn from_hex(secret_key_hex: &str) -> Result<Self, TunnelError> {
        let bytes = hex::decode(secret_key_hex.trim())
            .map_err(|e| TunnelError::InvalidSecretKey(format!("hex decode error: {e}")))?;
        if bytes.len() != 32 {
            return Err(TunnelError::InvalidSecretKey(format!(
                "expected 32 bytes, got {}",
                bytes.len()
            )));
        }
        let mut array = [0u8; 32];
        array.copy_from_slice(&bytes);
        Ok(Self {
            secret_key: SecretKey::from_bytes(&array),
        })
    }

    /// Exports the raw 32-byte secret key as lowercase hex for secure local storage.
    pub fn to_hex(&self) -> String {
        hex::encode(self.secret_key.to_bytes())
    }

    /// Returns the underlying iroh [`SecretKey`].
    pub fn secret_key(&self) -> SecretKey {
        self.secret_key.clone()
    }

    /// Returns the public [`EndpointId`] derived from this secret key.
    pub fn endpoint_id(&self) -> EndpointId {
        self.secret_key.public()
    }

    /// Returns the canonical string representation of this device's [`EndpointId`].
    pub fn endpoint_id_string(&self) -> String {
        self.endpoint_id().to_string()
    }
}

/// Generates a random 16-byte hex pairing nonce.
pub fn generate_pairing_nonce() -> String {
    let mut bytes = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Validates and parses an [`EndpointId`] from its canonical string form.
pub fn parse_endpoint_id(s: &str) -> Result<EndpointId, TunnelError> {
    s.trim()
        .parse::<EndpointId>()
        .map_err(|e| TunnelError::InvalidEndpointId(e.to_string()))
}
