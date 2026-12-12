//! POCO F7 (Android 17 / HyperOS 4) tunnel server: accepts E2EE QUIC sessions from
//! trusted Windows PCs over 4G/5G/Wi-Fi and forwards streams to `127.0.0.1:<adb_port>`.

use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use iroh::endpoint::{Connection, RecvStream, SendStream};
use iroh::{Endpoint, EndpointId, RelayMap};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;
use tokio::sync::{Mutex, Notify, broadcast};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::endpoint::{
    EndpointOptions, PeerAllowlist, build_endpoint, build_isolated_endpoint,
};
use crate::error::TunnelError;
use crate::identity::{DeviceIdentity, TransportPolicy, parse_endpoint_id};
use crate::protocol::{
    ControlMessage, DeviceTelemetry, STREAM_KIND_ADB_FORWARD, STREAM_KIND_CONTROL, TUNNEL_ALPN,
    read_control_message, write_control_message,
};

/// Configuration for running the POCO F7 side tunnel server.
#[derive(Debug, Clone)]
pub struct PhoneServerConfig {
    /// Device's persistent Ed25519 identity.
    pub identity: DeviceIdentity,
    /// Trusted Windows PC endpoint IDs allowed to connect.
    pub allowed_pc_ids: Vec<String>,
    /// Local loopback ADB port on the phone (typically `5555`).
    pub local_adb_port: u16,
    /// Optional custom relay URL.
    pub custom_relay_url: Option<String>,
    /// Transport policy (AutoP2p works great on 4G/5G with automatic relay fallback).
    pub transport_policy: TransportPolicy,
    /// Initial device telemetry metadata.
    pub initial_telemetry: DeviceTelemetry,
}

/// Runtime status snapshot for the Android companion UI & persistent notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, uniffi::Record)]
pub struct PhoneServerStatus {
    /// Whether the tunnel server is online and listening on the relay.
    pub is_running: bool,
    /// This phone's public iroh EndpointId.
    pub endpoint_id: String,
    /// Active home relay URL (if connected).
    pub home_relay_url: Option<String>,
    /// Number of currently connected trusted PC sessions.
    pub active_pc_sessions: u32,
    /// Short ID of the currently connected PC (if any).
    pub connected_pc_id: Option<String>,
    /// Whether `127.0.0.1:<adb_port>` is currently reachable on the phone.
    pub local_adb_ready: bool,
    /// Local ADB TCP port.
    pub adb_port: u16,
}

/// Live server instance running inside the Android foreground service (or Rust tests).
pub struct PhoneTunnelServer {
    endpoint: Endpoint,
    allowlist: PeerAllowlist,
    local_adb_port: u16,
    telemetry: Arc<RwLock<DeviceTelemetry>>,
    active_connections: Arc<Mutex<Vec<Connection>>>,
    emergency_tx: broadcast::Sender<String>,
    shutdown: Arc<Notify>,
    accept_task: JoinHandle<()>,
}

impl PhoneTunnelServer {
    /// Starts the POCO F7 server connected to public/custom iroh relays.
    pub async fn start(config: PhoneServerConfig) -> Result<Self, TunnelError> {
        let mut parsed_ids = Vec::with_capacity(config.allowed_pc_ids.len());
        for id_str in &config.allowed_pc_ids {
            parsed_ids.push(parse_endpoint_id(id_str)?);
        }
        let allowlist = PeerAllowlist::new(parsed_ids);

        let endpoint = build_endpoint(EndpointOptions {
            secret_key: config.identity.secret_key(),
            transport_policy: config.transport_policy,
            custom_relay_url: config.custom_relay_url.clone(),
            alpns: vec![TUNNEL_ALPN.to_vec()],
            allowlist: Some(allowlist.clone()),
        })
        .await?;

        Self::start_with_endpoint(endpoint, allowlist, config).await
    }

    /// Starts the server on an isolated custom [`RelayMap`] (for offline tests / private relay).
    pub async fn start_isolated(
        config: PhoneServerConfig,
        relay_map: RelayMap,
    ) -> Result<Self, TunnelError> {
        let mut parsed_ids = Vec::with_capacity(config.allowed_pc_ids.len());
        for id_str in &config.allowed_pc_ids {
            parsed_ids.push(parse_endpoint_id(id_str)?);
        }
        let allowlist = PeerAllowlist::new(parsed_ids);

        let endpoint = build_isolated_endpoint(
            config.identity.secret_key(),
            config.transport_policy,
            relay_map,
            vec![TUNNEL_ALPN.to_vec()],
            Some(allowlist.clone()),
        )
        .await?;

        Self::start_with_endpoint(endpoint, allowlist, config).await
    }

    async fn start_with_endpoint(
        endpoint: Endpoint,
        allowlist: PeerAllowlist,
        config: PhoneServerConfig,
    ) -> Result<Self, TunnelError> {
        tokio::time::timeout(Duration::from_secs(15), endpoint.online())
            .await
            .map_err(|_| {
                TunnelError::EndpointBind("timed out waiting for phone home relay".into())
            })?;

        let mut initial_telemetry = config.initial_telemetry;
        initial_telemetry.adb_port = config.local_adb_port;
        initial_telemetry.local_adb_ready = probe_local_adb(config.local_adb_port).await;

        let telemetry = Arc::new(RwLock::new(initial_telemetry));
        let active_connections: Arc<Mutex<Vec<Connection>>> = Arc::new(Mutex::new(Vec::new()));
        let (emergency_tx, _) = broadcast::channel::<String>(8);
        let shutdown = Arc::new(Notify::new());

        let ep_clone = endpoint.clone();
        let allowlist_clone = allowlist.clone();
        let telemetry_clone = telemetry.clone();
        let active_clone = active_connections.clone();
        let emergency_clone = emergency_tx.clone();
        let shutdown_clone = shutdown.clone();
        let adb_port = config.local_adb_port;

        info!(
            phone_id = %endpoint.id().fmt_short(),
            adb_port,
            "POCO F7 E2EE tunnel server online"
        );

        let accept_task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown_clone.notified() => {
                        debug!("Phone tunnel accept loop shutting down");
                        break;
                    }
                    incoming = ep_clone.accept() => {
                        let Some(incoming) = incoming else {
                            break;
                        };
                        let allowlist_inner = allowlist_clone.clone();
                        let telemetry_inner = telemetry_clone.clone();
                        let active_inner = active_clone.clone();
                        let emergency_rx = emergency_clone.subscribe();

                        tokio::spawn(async move {
                            let accepting = match incoming.accept() {
                                Ok(a) => a,
                                Err(err) => {
                                    debug!(%err, "incoming connection accept error");
                                    return;
                                }
                            };
                            let conn = match accepting.await {
                                Ok(c) => c,
                                Err(err) => {
                                    debug!(%err, "incoming handshake rejected/failed");
                                    return;
                                }
                            };
                            let remote_id = conn.remote_id();
                            // Defense-in-depth second check alongside AllowlistHook.
                            if !allowlist_inner.contains(&remote_id) {
                                warn!(remote = %remote_id.fmt_short(), "Closing unauthorized connection");
                                conn.close(403u32.into(), b"unauthorized");
                                return;
                            }

                            info!(pc = %remote_id.fmt_short(), "Trusted Windows PC connected");
                            {
                                let mut guard = active_inner.lock().await;
                                guard.retain(|c| c.close_reason().is_none());
                                guard.push(conn.clone());
                            }

                            handle_pc_connection(conn.clone(), adb_port, telemetry_inner, emergency_rx).await;

                            let mut guard = active_inner.lock().await;
                            guard.retain(|c| c.stable_id() != conn.stable_id());
                            info!(pc = %remote_id.fmt_short(), "Windows PC session ended");
                        });
                    }
                }
            }
        });

        Ok(Self {
            endpoint,
            allowlist,
            local_adb_port: config.local_adb_port,
            telemetry,
            active_connections,
            emergency_tx,
            shutdown,
            accept_task,
        })
    }

    /// Returns this server's public [`EndpointId`].
    pub fn endpoint_id(&self) -> EndpointId {
        self.endpoint.id()
    }

    /// Returns the active home relay URL if connected.
    pub fn home_relay_url(&self) -> Option<String> {
        self.endpoint
            .addr()
            .relay_urls()
            .next()
            .map(|u| u.to_string())
    }

    /// Grants trust to a Windows PC endpoint ID (takes effect immediately).
    pub fn allow_pc(&self, pc_endpoint_id: &str) -> Result<(), TunnelError> {
        let id = parse_endpoint_id(pc_endpoint_id)?;
        self.allowlist.allow(id);
        Ok(())
    }

    /// Revokes trust from a Windows PC and terminates any live session from it.
    pub async fn revoke_pc(&self, pc_endpoint_id: &str) -> Result<(), TunnelError> {
        let id = parse_endpoint_id(pc_endpoint_id)?;
        self.allowlist.revoke(&id);
        let mut guard = self.active_connections.lock().await;
        for conn in guard.iter() {
            if conn.remote_id() == id {
                conn.close(403u32.into(), b"revoked_by_phone");
            }
        }
        guard.retain(|c| c.remote_id() != id);
        Ok(())
    }

    /// Updates live phone telemetry (battery, 5G/4G network type, HyperOS metadata).
    pub fn update_telemetry(&self, mut next: DeviceTelemetry) {
        next.adb_port = self.local_adb_port;
        if let Ok(mut guard) = self.telemetry.write() {
            *guard = next;
        }
    }

    /// Immediately terminates all active PC remote control sessions (Emergency Disconnect button).
    pub async fn emergency_disconnect(&self, reason: &str) {
        let _ = self.emergency_tx.send(reason.to_string());
        // Brief grace window so EmergencyDisconnect control frames flush before hard close.
        tokio::time::sleep(Duration::from_millis(80)).await;
        let mut guard = self.active_connections.lock().await;
        for conn in guard.drain(..) {
            conn.close(1u32.into(), b"emergency_disconnect");
        }
    }

    /// Computes a current status snapshot for the Android companion UI.
    pub async fn status(&self) -> PhoneServerStatus {
        let local_adb_ready = probe_local_adb(self.local_adb_port).await;
        if let Ok(mut guard) = self.telemetry.write() {
            guard.local_adb_ready = local_adb_ready;
        }
        let guard = self.active_connections.lock().await;
        let active: Vec<&Connection> = guard
            .iter()
            .filter(|c| c.close_reason().is_none())
            .collect();
        let connected_pc_id = active.first().map(|c| c.remote_id().to_string());

        PhoneServerStatus {
            is_running: !self.endpoint.is_closed(),
            endpoint_id: self.endpoint.id().to_string(),
            home_relay_url: self.home_relay_url(),
            active_pc_sessions: active.len() as u32,
            connected_pc_id,
            local_adb_ready,
            adb_port: self.local_adb_port,
        }
    }

    /// Shuts down the server and closes all connections.
    pub async fn shutdown(self) {
        self.shutdown.notify_waiters();
        self.emergency_disconnect("phone_service_stopped").await;
        self.accept_task.abort();
        self.endpoint.close().await;
    }
}

async fn handle_pc_connection(
    conn: Connection,
    adb_port: u16,
    telemetry: Arc<RwLock<DeviceTelemetry>>,
    mut emergency_rx: broadcast::Receiver<String>,
) {
    loop {
        tokio::select! {
            _ = conn.closed() => break,
            Ok(reason) = emergency_rx.recv() => {
                debug!(%reason, "Closing PC connection due to emergency disconnect");
                conn.close(1u32.into(), b"emergency_disconnect");
                break;
            }
            bi = conn.accept_bi() => {
                match bi {
                    Ok((send, mut recv)) => {
                        let telemetry_clone = telemetry.clone();
                        let emergency_sub = emergency_rx.resubscribe();
                        tokio::spawn(async move {
                            let mut kind = [0u8; 1];
                            if let Err(err) = recv.read_exact(&mut kind).await {
                                debug!(%err, "failed reading stream kind header");
                                return;
                            }
                            match kind[0] {
                                STREAM_KIND_ADB_FORWARD => {
                                    handle_adb_forward_stream(send, recv, adb_port).await;
                                }
                                STREAM_KIND_CONTROL => {
                                    handle_control_stream(send, recv, adb_port, telemetry_clone, emergency_sub).await;
                                }
                                unknown => {
                                    warn!(unknown, "Rejected unknown QUIC stream kind");
                                }
                            }
                        });
                    }
                    Err(err) => {
                        debug!(%err, "accept_bi loop ended");
                        break;
                    }
                }
            }
        }
    }
}

async fn handle_adb_forward_stream(
    mut quic_send: SendStream,
    mut quic_recv: RecvStream,
    adb_port: u16,
) {
    // Strictly loopback: never forward to non-localhost addresses.
    let target = SocketAddr::from(([127, 0, 0, 1], adb_port));
    let tcp_stream = match TcpStream::connect(target).await {
        Ok(s) => {
            let _ = s.set_nodelay(true);
            s
        }
        Err(err) => {
            warn!(%target, %err, "Failed connecting to local adbd on phone loopback");
            let _ = quic_send.finish();
            return;
        }
    };

    let (mut tcp_read, mut tcp_write) = tcp_stream.into_split();

    let pc_to_adbd = async {
        let res = tokio::io::copy(&mut quic_recv, &mut tcp_write).await;
        let _ = tcp_write.shutdown().await;
        res
    };

    let adbd_to_pc = async {
        let res = tokio::io::copy(&mut tcp_read, &mut quic_send).await;
        let _ = quic_send.finish();
        res
    };

    let _ = tokio::join!(pc_to_adbd, adbd_to_pc);
}

async fn handle_control_stream(
    mut quic_send: SendStream,
    mut quic_recv: RecvStream,
    adb_port: u16,
    telemetry: Arc<RwLock<DeviceTelemetry>>,
    mut emergency_rx: broadcast::Receiver<String>,
) {
    loop {
        tokio::select! {
            Ok(reason) = emergency_rx.recv() => {
                let msg = ControlMessage::EmergencyDisconnect { reason };
                let _ = write_control_message(&mut quic_send, &msg).await;
                let _ = quic_send.finish();
                break;
            }
            msg_res = read_control_message(&mut quic_recv) => {
                match msg_res {
                    Ok(Some(ControlMessage::Ping { seq, sent_at_ms })) => {
                        let local_adb_ready = probe_local_adb(adb_port).await;
                        let snapshot = {
                            let mut current = telemetry
                                .read()
                                .map(|g| g.clone())
                                .unwrap_or_default();
                            current.adb_port = adb_port;
                            current.local_adb_ready = local_adb_ready;
                            current
                        };
                        let pong = ControlMessage::Pong {
                            seq,
                            sent_at_ms,
                            telemetry: snapshot,
                        };
                        if let Err(err) = write_control_message(&mut quic_send, &pong).await {
                            debug!(%err, "failed sending control pong");
                            break;
                        }
                    }
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(err) => {
                        debug!(%err, "control stream read error");
                        break;
                    }
                }
            }
        }
    }
}

/// Checks whether local `adbd` is accepting loopback TCP connections on `127.0.0.1:<port>`.
pub async fn probe_local_adb(port: u16) -> bool {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    tokio::time::timeout(Duration::from_millis(350), TcpStream::connect(addr))
        .await
        .map(|res| res.is_ok())
        .unwrap_or(false)
}
