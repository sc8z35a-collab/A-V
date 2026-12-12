//! UniFFI (Kotlin/Android) foreign-function interface for `tunnel-core`.

use std::sync::Arc;
use tokio::sync::Mutex;

use crate::error::TunnelError;
use crate::identity::{DeviceIdentity, TransportPolicy, generate_pairing_nonce};
use crate::protocol::{DeviceTelemetry, PairingRole, PairingTicket, compute_sas_code};
use crate::server::{PhoneServerConfig, PhoneServerStatus, PhoneTunnelServer, probe_local_adb};

/// Generates a new random Ed25519 secret key encoded as 64 lowercase hex characters.
#[uniffi::export]
pub fn generate_secret_key_hex() -> String {
    DeviceIdentity::generate().to_hex()
}

/// Derives the public iroh EndpointId string from a stored hex secret key.
#[uniffi::export]
pub fn endpoint_id_from_secret_key(secret_key_hex: String) -> Result<String, TunnelError> {
    let identity = DeviceIdentity::from_hex(&secret_key_hex)?;
    Ok(identity.endpoint_id_string())
}

/// Encodes a pairing ticket into a QR-scannable `pocoremote://pair/v1/...` URI.
#[uniffi::export]
pub fn create_pairing_ticket_uri(
    role: PairingRole,
    endpoint_id: String,
    device_name: String,
    relay_url: Option<String>,
    adb_port: u16,
) -> Result<String, TunnelError> {
    let ticket = PairingTicket {
        version: 1,
        role,
        endpoint_id,
        device_name,
        relay_url,
        pairing_nonce: generate_pairing_nonce(),
        adb_port,
    };
    ticket.to_uri()
}

/// Decodes and validates a QR pairing URI.
#[uniffi::export]
pub fn decode_pairing_ticket_uri(uri: String) -> Result<PairingTicket, TunnelError> {
    PairingTicket::from_uri(&uri)
}

/// Computes the symmetric 6-digit Short Authentication String (SAS) for visual MITM verification.
#[uniffi::export]
pub fn compute_verification_code(endpoint_id_a: String, endpoint_id_b: String) -> String {
    compute_sas_code(&endpoint_id_a, &endpoint_id_b)
}

/// Synchronous wrapper around the POCO F7 E2EE tunnel server designed for Android Services.
#[derive(uniffi::Object)]
pub struct AndroidTunnelService {
    runtime: tokio::runtime::Runtime,
    server: Arc<Mutex<Option<PhoneTunnelServer>>>,
}

#[uniffi::export]
impl AndroidTunnelService {
    /// Creates a new Android tunnel service backed by a multi-threaded Tokio runtime.
    #[uniffi::constructor]
    pub fn new() -> Result<Arc<Self>, TunnelError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|e| TunnelError::InvalidState(format!("tokio runtime init failed: {e}")))?;
        Ok(Arc::new(Self {
            runtime,
            server: Arc::new(Mutex::new(None)),
        }))
    }

    /// Starts listening on the iroh relay for trusted Windows PC connections.
    pub fn start(
        &self,
        secret_key_hex: String,
        allowed_pc_ids: Vec<String>,
        local_adb_port: u16,
        custom_relay_url: Option<String>,
        transport_policy: TransportPolicy,
        initial_telemetry: DeviceTelemetry,
    ) -> Result<PhoneServerStatus, TunnelError> {
        let identity = DeviceIdentity::from_hex(&secret_key_hex)?;
        let config = PhoneServerConfig {
            identity,
            allowed_pc_ids,
            local_adb_port,
            custom_relay_url,
            transport_policy,
            initial_telemetry,
        };

        self.runtime.block_on(async {
            let mut guard = self.server.lock().await;
            if let Some(prev) = guard.take() {
                prev.shutdown().await;
            }
            let srv = PhoneTunnelServer::start(config).await?;
            let status = srv.status().await;
            *guard = Some(srv);
            Ok(status)
        })
    }

    /// Adds a newly paired Windows PC endpoint ID to the live Zero-Trust allowlist.
    pub fn allow_pc(&self, pc_endpoint_id: String) -> Result<(), TunnelError> {
        self.runtime.block_on(async {
            let guard = self.server.lock().await;
            if let Some(srv) = guard.as_ref() {
                srv.allow_pc(&pc_endpoint_id)?;
            }
            Ok(())
        })
    }

    /// Revokes a Windows PC endpoint ID and disconnects it immediately.
    pub fn revoke_pc(&self, pc_endpoint_id: String) -> Result<(), TunnelError> {
        self.runtime.block_on(async {
            let guard = self.server.lock().await;
            if let Some(srv) = guard.as_ref() {
                srv.revoke_pc(&pc_endpoint_id).await?;
            }
            Ok(())
        })
    }

    /// Updates phone telemetry (battery, 5G/4G network status, HyperOS info).
    pub fn update_telemetry(&self, telemetry: DeviceTelemetry) {
        self.runtime.block_on(async {
            let guard = self.server.lock().await;
            if let Some(srv) = guard.as_ref() {
                srv.update_telemetry(telemetry);
            }
        });
    }

    /// Immediately terminates all active PC sessions while keeping or preparing shutdown.
    pub fn emergency_disconnect(&self, reason: String) {
        self.runtime.block_on(async {
            let guard = self.server.lock().await;
            if let Some(srv) = guard.as_ref() {
                srv.emergency_disconnect(&reason).await;
            }
        });
    }

    /// Stops the tunnel server completely.
    pub fn stop(&self) {
        self.runtime.block_on(async {
            let mut guard = self.server.lock().await;
            if let Some(srv) = guard.take() {
                srv.shutdown().await;
            }
        });
    }

    /// Returns the live status of the phone tunnel server (non-destructive; never probes `adbd`).
    pub fn get_status(&self, fallback_endpoint_id: String, adb_port: u16) -> PhoneServerStatus {
        self.runtime.block_on(async {
            let guard = self.server.lock().await;
            if let Some(srv) = guard.as_ref() {
                srv.status().await
            } else {
                PhoneServerStatus {
                    is_running: false,
                    endpoint_id: fallback_endpoint_id,
                    home_relay_url: None,
                    active_pc_sessions: 0,
                    connected_pc_id: None,
                    local_adb_ready: false,
                    adb_port,
                }
            }
        })
    }

    /// Performs a safe one-shot check of local `adbd` on `127.0.0.1:<adb_port>`.
    /// If the tunnel server is running with an active ADB stream, returns `true` without probing TCP.
    pub fn check_local_adb_ready(&self, adb_port: u16) -> bool {
        self.runtime.block_on(async {
            let guard = self.server.lock().await;
            if let Some(srv) = guard.as_ref() {
                srv.probe_local_adb_now().await
            } else {
                probe_local_adb(adb_port).await
            }
        })
    }
}
