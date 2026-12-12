//! Wire protocol, stream multiplexing headers, telemetry frames, and QR pairing tickets.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::error::TunnelError;

/// ALPN identifier negotiated over iroh TLS 1.3 / QUIC.
pub const TUNNEL_ALPN: &[u8] = b"poco-remote/adb-tunnel/1";

/// Stream kind: raw bidirectional TCP tunnel forwarded to phone `127.0.0.1:<adb_port>`.
pub const STREAM_KIND_ADB_FORWARD: u8 = 0x01;

/// Stream kind: length-prefixed JSON control, heartbeat (RTT), and device telemetry.
pub const STREAM_KIND_CONTROL: u8 = 0x02;

/// QUIC stream application error code used when the phone's loopback `adbd` refuses connection.
pub const STREAM_ERR_LOCAL_ADB_REFUSED: u32 = 55;

/// URI prefix for QR code pairing tickets.
pub const PAIRING_URI_PREFIX: &str = "pocoremote://pair/v1/";

/// Maximum allowed control JSON frame size (64 KiB).
const MAX_CONTROL_FRAME_BYTES: usize = 64 * 1024;

/// Role of the endpoint that issued a pairing ticket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum PairingRole {
    /// Issued by the Windows 11 desktop client (PC scans/displays QR).
    DesktopPc,
    /// Issued by the POCO F7 Android companion app.
    AndroidPhone,
}

/// Pairing ticket payload encoded into QR codes or copyable setup tokens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct PairingTicket {
    /// Schema version (currently 1).
    pub version: u8,
    /// Issuer role.
    pub role: PairingRole,
    /// Hex/z-base-32 encoded iroh EndpointId (Ed25519 public key).
    pub endpoint_id: String,
    /// Human-readable label, e.g. "POCO F7 (HyperOS 4)" or "Windows 11 PC".
    pub device_name: String,
    /// Optional home relay URL hint to accelerate first handshake across CGNAT.
    pub relay_url: Option<String>,
    /// One-time random pairing nonce (hex) for out-of-band confirmation.
    pub pairing_nonce: String,
    /// Target local ADB TCP port on the Android device (default 5555).
    pub adb_port: u16,
}

impl PairingTicket {
    /// Encodes the pairing ticket into a compact QR-friendly URI.
    pub fn to_uri(&self) -> Result<String, TunnelError> {
        let json = serde_json::to_vec(self)
            .map_err(|e| TunnelError::InvalidPairingTicket(e.to_string()))?;
        let encoded = URL_SAFE_NO_PAD.encode(json);
        Ok(format!("{PAIRING_URI_PREFIX}{encoded}"))
    }

    /// Parses and validates a pairing ticket URI.
    pub fn from_uri(uri: &str) -> Result<Self, TunnelError> {
        let trimmed = uri.trim();
        let payload = trimmed.strip_prefix(PAIRING_URI_PREFIX).ok_or_else(|| {
            TunnelError::InvalidPairingTicket(format!(
                "ticket must start with {PAIRING_URI_PREFIX}"
            ))
        })?;
        let raw = URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|e| TunnelError::InvalidPairingTicket(format!("base64 decode error: {e}")))?;
        let ticket: Self = serde_json::from_slice(&raw)
            .map_err(|e| TunnelError::InvalidPairingTicket(format!("json decode error: {e}")))?;

        if ticket.version != 1 {
            return Err(TunnelError::InvalidPairingTicket(format!(
                "unsupported ticket version: {}",
                ticket.version
            )));
        }
        // Validate endpoint_id parses as a genuine iroh EndpointId.
        ticket
            .endpoint_id
            .parse::<iroh::EndpointId>()
            .map_err(|e| TunnelError::InvalidEndpointId(e.to_string()))?;

        if let Some(ref url) = ticket.relay_url {
            url.parse::<iroh::RelayUrl>()
                .map_err(|e| TunnelError::InvalidRelayUrl(e.to_string()))?;
        }
        if ticket.adb_port == 0 {
            return Err(TunnelError::InvalidPairingTicket(
                "adb_port must be > 0".into(),
            ));
        }
        Ok(ticket)
    }
}

/// Computes a symmetric 6-digit Short Authentication String (SAS) from two endpoint IDs.
/// Both the Windows 11 PC and POCO F7 display the same 6-digit code regardless of argument order,
/// allowing the user to visually verify against MITM during pairing.
pub fn compute_sas_code(id_a: &str, id_b: &str) -> String {
    let (first, second) = if id_a <= id_b {
        (id_a, id_b)
    } else {
        (id_b, id_a)
    };
    let mut hasher = Sha256::new();
    hasher.update(b"poco-remote-sas-v1:");
    hasher.update(first.as_bytes());
    hasher.update(b":");
    hasher.update(second.as_bytes());
    let digest = hasher.finalize();
    let val = u32::from_be_bytes([digest[0], digest[1], digest[2], digest[3]]) % 1_000_000;
    format!("{val:06}")
}

/// Live device telemetry reported by POCO F7 over the encrypted control stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct DeviceTelemetry {
    /// Device model name (e.g., "POCO F7").
    pub device_model: String,
    /// Android version string (e.g., "Android 17 (API 37)").
    pub android_version: String,
    /// HyperOS version string (e.g., "HyperOS 4.0").
    pub hyperos_version: String,
    /// Active network transport on phone (e.g., "5G", "4G LTE", "Wi-Fi", "Offline").
    pub network_type: String,
    /// Battery percentage (0..=100), or -1 if unknown.
    pub battery_percent: i32,
    /// Whether the phone is currently charging.
    pub is_charging: bool,
    /// Whether local `adbd` is accepting connections on `127.0.0.1:<adb_port>`.
    pub local_adb_ready: bool,
    /// Local ADB TCP port currently targeted (typically 5555).
    pub adb_port: u16,
    /// Hint on whether HyperOS USB Debugging (Security Settings) / UHID is recommended.
    pub recommend_uhid: bool,
}

impl Default for DeviceTelemetry {
    fn default() -> Self {
        Self {
            device_model: "POCO F7".to_string(),
            android_version: "Android 17 (API 37)".to_string(),
            hyperos_version: "HyperOS 4".to_string(),
            network_type: "5G".to_string(),
            battery_percent: -1,
            is_charging: false,
            local_adb_ready: false,
            adb_port: 5555,
            recommend_uhid: true,
        }
    }
}

/// Messages exchanged over the encrypted control stream (`STREAM_KIND_CONTROL`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlMessage {
    /// Heartbeat ping from PC to measure application-layer RTT.
    Ping { seq: u64, sent_at_ms: u64 },
    /// Heartbeat pong echoed by phone along with fresh telemetry.
    Pong {
        seq: u64,
        sent_at_ms: u64,
        telemetry: DeviceTelemetry,
    },
    /// Unsolicited telemetry push from phone when status changes (e.g., 5G -> 4G, ADB status).
    TelemetryPush { telemetry: DeviceTelemetry },
    /// Phone user tapped "Emergency Disconnect" in the persistent notification.
    EmergencyDisconnect { reason: String },
}

/// Writes a length-prefixed JSON control frame onto an async stream.
pub async fn write_control_message<W: AsyncWrite + Unpin>(
    writer: &mut W,
    msg: &ControlMessage,
) -> Result<(), TunnelError> {
    let payload = serde_json::to_vec(msg)
        .map_err(|e| TunnelError::ProtocolError(format!("serialize control msg: {e}")))?;
    if payload.len() > MAX_CONTROL_FRAME_BYTES {
        return Err(TunnelError::ProtocolError(
            "control frame exceeds maximum allowed size".into(),
        ));
    }
    let len = payload.len() as u32;
    writer.write_all(&len.to_be_bytes()).await?;
    writer.write_all(&payload).await?;
    writer.flush().await?;
    Ok(())
}

/// Reads a length-prefixed JSON control frame from an async stream.
/// Returns `Ok(None)` on clean EOF.
pub async fn read_control_message<R: AsyncRead + Unpin>(
    reader: &mut R,
) -> Result<Option<ControlMessage>, TunnelError> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(TunnelError::Io(e.to_string())),
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_CONTROL_FRAME_BYTES {
        return Err(TunnelError::ProtocolError(format!(
            "invalid control frame length: {len}"
        )));
    }
    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await?;
    let msg = serde_json::from_slice(&payload)
        .map_err(|e| TunnelError::ProtocolError(format!("deserialize control msg: {e}")))?;
    Ok(Some(msg))
}
