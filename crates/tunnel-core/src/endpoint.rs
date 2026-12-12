//! iroh Endpoint builder, Zero-Trust peer allowlist hook, and path inspection utilities.

use std::collections::HashSet;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use iroh::endpoint::{
    AfterHandshakeOutcome, Connection, EndpointHooks, QuicTransportConfig, VarInt, presets,
};
use iroh::{Endpoint, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};

use crate::error::TunnelError;
use crate::identity::TransportPolicy;

/// Builds a real-time low-latency QUIC transport config that prevents multi-second video bufferbloat
/// across cellular / relay links while still sustaining >20 Mbps over direct P2P paths.
fn low_latency_quic_config() -> QuicTransportConfig {
    QuicTransportConfig::builder()
        .stream_receive_window(VarInt::from_u32(128 * 1024))
        .receive_window(VarInt::from_u32(256 * 1024))
        .send_window(192 * 1024)
        .initial_rtt(Duration::from_millis(40))
        .keep_alive_interval(Duration::from_secs(5))
        .build()
}

/// Shared mutable allowlist of trusted remote peer [`EndpointId`]s.
/// Connections from peers absent from this list are rejected immediately after the TLS handshake.
#[derive(Debug, Clone, Default)]
pub struct PeerAllowlist {
    allowed: Arc<RwLock<HashSet<EndpointId>>>,
}

impl PeerAllowlist {
    /// Creates an allowlist seeded with an initial set of trusted peer IDs.
    pub fn new(initial: impl IntoIterator<Item = EndpointId>) -> Self {
        let set: HashSet<EndpointId> = initial.into_iter().collect();
        Self {
            allowed: Arc::new(RwLock::new(set)),
        }
    }

    /// Adds a peer ID to the trusted allowlist.
    pub fn allow(&self, peer: EndpointId) {
        if let Ok(mut guard) = self.allowed.write() {
            guard.insert(peer);
        }
    }

    /// Removes a peer ID from the trusted allowlist.
    pub fn revoke(&self, peer: &EndpointId) {
        if let Ok(mut guard) = self.allowed.write() {
            guard.remove(peer);
        }
    }

    /// Checks whether a peer ID is currently trusted.
    pub fn contains(&self, peer: &EndpointId) -> bool {
        self.allowed
            .read()
            .map(|guard| guard.contains(peer))
            .unwrap_or(false)
    }

    /// Returns a snapshot of all currently trusted peer IDs.
    pub fn list(&self) -> Vec<EndpointId> {
        self.allowed
            .read()
            .map(|guard| guard.iter().copied().collect())
            .unwrap_or_default()
    }
}

/// iroh [`EndpointHooks`] implementation enforcing Zero-Trust mutual public key authorization.
#[derive(Debug, Clone)]
pub struct AllowlistHook {
    allowlist: PeerAllowlist,
}

impl AllowlistHook {
    pub fn new(allowlist: PeerAllowlist) -> Self {
        Self { allowlist }
    }
}

impl EndpointHooks for AllowlistHook {
    async fn after_handshake<'a>(&'a self, conn: &'a Connection) -> AfterHandshakeOutcome {
        let remote = conn.remote_id();
        if self.allowlist.contains(&remote) {
            info!(remote = %remote.fmt_short(), "Authorized trusted peer");
            AfterHandshakeOutcome::Accept
        } else {
            warn!(remote = %remote.fmt_short(), "Rejected unauthorized peer");
            AfterHandshakeOutcome::Reject {
                error_code: VarInt::from_u32(403),
                reason: b"peer_not_in_allowlist".to_vec(),
            }
        }
    }
}

/// Configuration for building an iroh endpoint.
#[derive(Debug, Clone)]
pub struct EndpointOptions {
    pub secret_key: SecretKey,
    pub transport_policy: TransportPolicy,
    pub custom_relay_url: Option<String>,
    pub alpns: Vec<Vec<u8>>,
    pub allowlist: Option<PeerAllowlist>,
}

/// Builds a production iroh [`Endpoint`] respecting the chosen [`TransportPolicy`].
pub async fn build_endpoint(opts: EndpointOptions) -> Result<Endpoint, TunnelError> {
    let mut builder = Endpoint::builder(presets::N0)
        .secret_key(opts.secret_key)
        .alpns(opts.alpns)
        .transport_config(low_latency_quic_config());

    if opts.transport_policy == TransportPolicy::StrictRelayOnly {
        // Critical for Windows 11 non-admin guarantee: do not open external UDP sockets.
        builder = builder.clear_ip_transports();
    }

    if let Some(ref custom_url) = opts.custom_relay_url {
        let trimmed = custom_url.trim();
        if !trimmed.is_empty() {
            let parsed = trimmed
                .parse::<RelayUrl>()
                .map_err(|e| TunnelError::InvalidRelayUrl(e.to_string()))?;
            builder = builder.relay_mode(RelayMode::custom([parsed]));
        }
    }

    if let Some(allowlist) = opts.allowlist {
        builder = builder.hooks(AllowlistHook::new(allowlist));
    }

    builder
        .bind()
        .await
        .map_err(|e| TunnelError::EndpointBind(e.to_string()))
}

/// Builds an isolated endpoint connected to a custom [`RelayMap`] with no external DNS discovery.
/// Used by offline integration tests and private self-hosted relay deployments.
pub async fn build_isolated_endpoint(
    secret_key: SecretKey,
    transport_policy: TransportPolicy,
    relay_map: RelayMap,
    alpns: Vec<Vec<u8>>,
    allowlist: Option<PeerAllowlist>,
) -> Result<Endpoint, TunnelError> {
    let mut builder = Endpoint::builder(presets::Minimal)
        .secret_key(secret_key)
        .relay_mode(RelayMode::Custom(relay_map))
        .alpns(alpns)
        .transport_config(low_latency_quic_config());

    #[cfg(test)]
    {
        builder = builder.ca_tls_config(iroh::tls::CaTlsConfig::insecure_skip_verify());
    }

    if transport_policy == TransportPolicy::StrictRelayOnly {
        builder = builder.clear_ip_transports();
    }

    if let Some(allowlist) = allowlist {
        builder = builder.hooks(AllowlistHook::new(allowlist));
    }

    builder
        .bind()
        .await
        .map_err(|e| TunnelError::EndpointBind(e.to_string()))
}

/// Snapshot of the currently active network transport path and RTT for a live connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct ConnectionPathInfo {
    /// "direct_p2p", "relay_tls443", or "unknown".
    pub mode: String,
    /// Current QUIC smoothed RTT in milliseconds (if available).
    pub rtt_ms: Option<u32>,
    /// Human-readable active remote address or relay URL.
    pub detail: String,
}

/// Inspects an active iroh [`Connection`] to report whether traffic is P2P direct or relayed.
pub fn inspect_connection_path(conn: &Connection) -> ConnectionPathInfo {
    let paths = conn.paths();
    let selected = paths
        .iter()
        .find(|p| p.is_selected())
        .or_else(|| paths.iter().next());

    match selected {
        Some(path) => {
            let mode = if path.is_ip() {
                "direct_p2p".to_string()
            } else if path.is_relay() {
                "relay_tls443".to_string()
            } else {
                "custom".to_string()
            };
            let rtt_ms = u32::try_from(path.rtt().as_millis()).ok();
            let detail = format!("{:?}", path.remote_addr());
            ConnectionPathInfo {
                mode,
                rtt_ms,
                detail,
            }
        }
        None => ConnectionPathInfo {
            mode: "unknown".to_string(),
            rtt_ms: None,
            detail: "no active paths".to_string(),
        },
    }
}
