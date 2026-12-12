//! Windows PC tunnel client: connects over E2EE iroh QUIC to POCO F7 and exposes
//! a loopback-only (`127.0.0.1`) TCP proxy for local `adb` / `scrcpy v5.x`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use iroh::endpoint::Connection;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMap, RelayUrl};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, watch};
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::endpoint::{
    ConnectionPathInfo, EndpointOptions, PeerAllowlist, build_endpoint, build_isolated_endpoint,
    inspect_connection_path,
};
use crate::error::TunnelError;
use crate::identity::{DeviceIdentity, TransportPolicy, parse_endpoint_id};
use crate::protocol::{
    ControlMessage, DeviceTelemetry, STREAM_ERR_LOCAL_ADB_REFUSED, STREAM_KIND_ADB_FORWARD,
    STREAM_KIND_CONTROL, TUNNEL_ALPN, read_control_message, write_control_message,
};

/// Configuration for starting a PC-side E2EE tunnel to a paired POCO F7.
#[derive(Debug, Clone)]
pub struct PcTunnelConfig {
    /// Local Windows PC identity.
    pub identity: DeviceIdentity,
    /// Paired POCO F7 endpoint ID string.
    pub target_phone_id: String,
    /// Optional relay URL hint from pairing ticket (accelerates first connect).
    pub target_relay_url: Option<String>,
    /// Optional custom relay URL override for the local endpoint.
    pub custom_relay_url: Option<String>,
    /// StrictRelayOnly (Firewall UAC-free) or AutoP2p.
    pub transport_policy: TransportPolicy,
    /// Local loopback TCP port to bind on `127.0.0.1` (`0` = OS ephemeral port).
    pub local_adb_port: u16,
    /// Heartbeat interval for RTT and telemetry polling.
    pub heartbeat_interval: Duration,
}

/// Live status snapshot emitted by [`PcTunnelClient`] to the Tauri desktop UI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PcTunnelStatus {
    /// "disconnected", "connecting", "connected", or "error".
    pub state: String,
    /// Loopback TCP address (`127.0.0.1:<port>`) for `adb connect`.
    pub local_proxy_addr: Option<String>,
    /// Active remote POCO F7 endpoint ID.
    pub remote_phone_id: String,
    /// Active transport policy.
    pub transport_policy: TransportPolicy,
    /// Current path mode (`relay_tls443` / `direct_p2p`) and QUIC RTT.
    pub path: Option<ConnectionPathInfo>,
    /// Application-layer round-trip ping in milliseconds.
    pub app_rtt_ms: Option<u32>,
    /// Latest device telemetry reported by POCO F7.
    pub telemetry: Option<DeviceTelemetry>,
    /// Optional human-readable error or disconnect notice.
    pub last_message: Option<String>,
}

/// Running handle for a PC-side encrypted tunnel and its `127.0.0.1` ADB loopback proxy.
pub struct PcTunnelClient {
    endpoint: Endpoint,
    connection: Connection,
    local_proxy_addr: SocketAddr,
    status_rx: watch::Receiver<PcTunnelStatus>,
    shutdown: Arc<Notify>,
    tasks: Vec<JoinHandle<()>>,
}

impl PcTunnelClient {
    /// Connects to the paired POCO F7 over public/custom iroh relays and opens a loopback proxy.
    pub async fn connect(config: PcTunnelConfig) -> Result<Self, TunnelError> {
        let phone_id = parse_endpoint_id(&config.target_phone_id)?;
        let allowlist = PeerAllowlist::new([phone_id]);

        let endpoint = build_endpoint(EndpointOptions {
            secret_key: config.identity.secret_key(),
            transport_policy: config.transport_policy,
            custom_relay_url: config.custom_relay_url.clone(),
            alpns: vec![],
            allowlist: Some(allowlist),
        })
        .await?;

        Self::connect_with_endpoint(endpoint, phone_id, config).await
    }

    /// Connects using an isolated custom [`RelayMap`] (used in offline tests & private relays).
    pub async fn connect_isolated(
        config: PcTunnelConfig,
        relay_map: RelayMap,
    ) -> Result<Self, TunnelError> {
        let phone_id = parse_endpoint_id(&config.target_phone_id)?;
        let allowlist = PeerAllowlist::new([phone_id]);

        let endpoint = build_isolated_endpoint(
            config.identity.secret_key(),
            config.transport_policy,
            relay_map,
            vec![],
            Some(allowlist),
        )
        .await?;

        Self::connect_with_endpoint(endpoint, phone_id, config).await
    }

    async fn connect_with_endpoint(
        endpoint: Endpoint,
        phone_id: EndpointId,
        config: PcTunnelConfig,
    ) -> Result<Self, TunnelError> {
        // Wait for relay connection before dialing so NAT/CGNAT signaling succeeds promptly.
        tokio::time::timeout(Duration::from_secs(15), endpoint.online())
            .await
            .map_err(|_| {
                TunnelError::ConnectionFailed("timed out waiting for iroh relay online".into())
            })?;

        let mut target_addr = EndpointAddr::new(phone_id);
        if let Some(ref relay_hint) = config.target_relay_url {
            let trimmed = relay_hint.trim();
            if !trimmed.is_empty() {
                let parsed = trimmed
                    .parse::<RelayUrl>()
                    .map_err(|e| TunnelError::InvalidRelayUrl(e.to_string()))?;
                target_addr = target_addr.with_relay_url(parsed);
            }
        }

        info!(
            phone = %phone_id.fmt_short(),
            policy = ?config.transport_policy,
            "Dialing POCO F7 over E2EE QUIC tunnel"
        );

        let connection = tokio::time::timeout(
            Duration::from_secs(20),
            endpoint.connect(target_addr, TUNNEL_ALPN),
        )
        .await
        .map_err(|_| TunnelError::ConnectionFailed("QUIC handshake timed out".into()))?
        .map_err(|e| TunnelError::ConnectionFailed(e.to_string()))?;

        // Open the encrypted control stream and complete an initial Ping/Pong exchange before
        // reporting "connected". This guarantees server-side AllowlistHook rejections (403) fail
        // connect() deterministically and pre-populates live POCO F7 telemetry & RTT immediately.
        let (mut ctrl_send, mut ctrl_recv) = tokio::time::timeout(
            Duration::from_secs(8),
            connection.open_bi(),
        )
        .await
        .map_err(|_| TunnelError::ConnectionFailed("control stream open timed out".into()))?
        .map_err(|e| TunnelError::UnauthorizedPeer(format!("peer rejected connection: {e}")))?;

        ctrl_send
            .write_all(&[STREAM_KIND_CONTROL])
            .await
            .map_err(|e| TunnelError::UnauthorizedPeer(format!("peer closed control stream: {e}")))?;

        let ping_sent_ms = unix_timestamp_ms();
        write_control_message(
            &mut ctrl_send,
            &ControlMessage::Ping {
                seq: 0,
                sent_at_ms: ping_sent_ms,
            },
        )
        .await
        .map_err(|e| TunnelError::UnauthorizedPeer(format!("initial ping rejected: {e}")))?;

        let initial_pong = tokio::time::timeout(
            Duration::from_secs(8),
            read_control_message(&mut ctrl_recv),
        )
        .await
        .map_err(|_| TunnelError::ConnectionFailed("initial control pong timed out".into()))?
        .map_err(|e| TunnelError::UnauthorizedPeer(format!("peer rejected session: {e}")))?;

        let (initial_rtt_ms, initial_telemetry) = match initial_pong {
            Some(ControlMessage::Pong {
                sent_at_ms,
                telemetry,
                ..
            }) => (
                u32::try_from(unix_timestamp_ms().saturating_sub(sent_at_ms)).ok(),
                Some(telemetry),
            ),
            Some(ControlMessage::EmergencyDisconnect { reason }) => {
                return Err(TunnelError::ConnectionFailed(format!(
                    "phone disconnected: {reason}"
                )));
            }
            _ => {
                return Err(TunnelError::UnauthorizedPeer(
                    "peer closed connection before authorizing session".into(),
                ));
            }
        };

        // Bind strictly on 127.0.0.1 loopback (NEVER 0.0.0.0) to guarantee zero Windows Firewall UAC prompts.
        let bind_addr = SocketAddr::from(([127, 0, 0, 1], config.local_adb_port));
        let listener = TcpListener::bind(bind_addr)
            .await
            .map_err(|e| TunnelError::LocalProxyFailed(format!("bind {bind_addr}: {e}")))?;
        let local_proxy_addr = listener
            .local_addr()
            .map_err(|e| TunnelError::LocalProxyFailed(e.to_string()))?;

        info!(
            local_proxy = %local_proxy_addr,
            phone = %phone_id.fmt_short(),
            "Loopback ADB tunnel proxy ready"
        );

        let initial_path = inspect_connection_path(&connection);
        let initial_status = PcTunnelStatus {
            state: "connected".to_string(),
            local_proxy_addr: Some(local_proxy_addr.to_string()),
            remote_phone_id: phone_id.to_string(),
            transport_policy: config.transport_policy,
            path: Some(initial_path),
            app_rtt_ms: initial_rtt_ms,
            telemetry: initial_telemetry,
            last_message: Some("Encrypted tunnel established".to_string()),
        };

        let (status_tx, status_rx) = watch::channel(initial_status);
        let shutdown = Arc::new(Notify::new());
        let mut tasks = Vec::new();

        // Task 1: Accept loopback ADB TCP connections and multiplex each over a QUIC bi-stream.
        let accept_conn = connection.clone();
        let accept_shutdown = shutdown.clone();
        let accept_status_tx = status_tx.clone();
        tasks.push(tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = accept_shutdown.notified() => {
                        debug!("Loopback ADB proxy accept loop stopping");
                        break;
                    }
                    reason = accept_conn.closed() => {
                        warn!(?reason, "Remote QUIC tunnel closed");
                        accept_status_tx.send_modify(|s| {
                            s.state = "disconnected".to_string();
                            s.last_message = Some(format!("Tunnel closed: {reason}"));
                        });
                        break;
                    }
                    accept_res = listener.accept() => {
                        match accept_res {
                            Ok((tcp_stream, peer_addr)) => {
                                debug!(%peer_addr, "Accepted local loopback ADB stream");
                                let _ = tcp_stream.set_nodelay(true);
                                let conn_clone = accept_conn.clone();
                                let status_tx_clone = accept_status_tx.clone();
                                tokio::spawn(async move {
                                    if let Err(err) = forward_adb_tcp_stream(
                                        tcp_stream,
                                        conn_clone,
                                        status_tx_clone,
                                    )
                                    .await
                                    {
                                        debug!(%err, "ADB forwarded stream ended");
                                    }
                                });
                            }
                            Err(err) => {
                                warn!(%err, "Loopback TCP accept error");
                                break;
                            }
                        }
                    }
                }
            }
        }));

        // Task 2: Maintain the established encrypted control/heartbeat stream for RTT & telemetry.
        let ctrl_conn = connection.clone();
        let ctrl_shutdown = shutdown.clone();
        let ctrl_status_tx = status_tx.clone();
        let interval = config.heartbeat_interval;
        tasks.push(tokio::spawn(async move {
            if let Err(err) = run_control_loop(
                ctrl_conn,
                ctrl_send,
                ctrl_recv,
                ctrl_status_tx,
                ctrl_shutdown,
                interval,
            )
            .await
            {
                debug!(%err, "Control loop ended");
            }
        }));

        Ok(Self {
            endpoint,
            connection,
            local_proxy_addr,
            status_rx,
            shutdown,
            tasks,
        })
    }

    /// Returns the loopback address (`127.0.0.1:<port>`) that `adb connect` should target.
    pub fn local_proxy_addr(&self) -> SocketAddr {
        self.local_proxy_addr
    }

    /// Returns a snapshot of the current tunnel status.
    pub fn status(&self) -> PcTunnelStatus {
        self.status_rx.borrow().clone()
    }

    /// Subscribes to live status updates.
    pub fn subscribe_status(&self) -> watch::Receiver<PcTunnelStatus> {
        self.status_rx.clone()
    }

    /// Cleanly disconnects the encrypted tunnel and closes the loopback proxy.
    pub async fn shutdown(self) {
        self.shutdown.notify_waiters();
        self.connection
            .close(0u32.into(), b"pc_client_disconnect");
        for handle in self.tasks {
            handle.abort();
        }
        self.endpoint.close().await;
    }
}

async fn forward_adb_tcp_stream(
    tcp_stream: TcpStream,
    conn: Connection,
    status_tx: watch::Sender<PcTunnelStatus>,
) -> Result<(), TunnelError> {
    let (mut quic_send, mut quic_recv) = conn
        .open_bi()
        .await
        .map_err(|e| TunnelError::ConnectionFailed(format!("open_bi failed: {e}")))?;

    // Prefix stream with ADB forward header byte.
    quic_send
        .write_all(&[STREAM_KIND_ADB_FORWARD])
        .await
        .map_err(|e| TunnelError::Io(e.to_string()))?;

    let (mut tcp_read, mut tcp_write) = tcp_stream.into_split();

    let pc_to_phone = async {
        let res = tokio::io::copy(&mut tcp_read, &mut quic_send).await;
        let _ = quic_send.finish();
        res
    };

    let status_tx_recv = status_tx.clone();
    let phone_to_pc = async {
        let mut buf = [0u8; 16 * 1024];
        let mut received_any = false;
        loop {
            match quic_recv.read(&mut buf).await {
                Ok(Some(n)) => {
                    if !received_any {
                        received_any = true;
                        status_tx_recv.send_modify(|s| {
                            if let Some(ref mut tel) = s.telemetry {
                                tel.local_adb_ready = true;
                            }
                        });
                    }
                    if let Err(e) = tcp_write.write_all(&buf[..n]).await {
                        return Err(e.to_string());
                    }
                }
                Ok(None) => {
                    let _ = tcp_write.shutdown().await;
                    return Ok(false);
                }
                Err(iroh::endpoint::ReadError::Reset(code)) => {
                    let _ = tcp_write.shutdown().await;
                    let refused = code.into_inner() == u64::from(STREAM_ERR_LOCAL_ADB_REFUSED);
                    if refused {
                        status_tx_recv.send_modify(|s| {
                            if let Some(ref mut tel) = s.telemetry {
                                tel.local_adb_ready = false;
                            }
                            s.last_message = Some(
                                "Phone local adbd (127.0.0.1:5555) refused connection".to_string(),
                            );
                        });
                    }
                    return Ok(refused);
                }
                Err(e) => {
                    let _ = tcp_write.shutdown().await;
                    return Err(e.to_string());
                }
            }
        }
    };

    tokio::pin!(pc_to_phone);
    tokio::pin!(phone_to_pc);

    tokio::select! {
        r1 = &mut pc_to_phone => {
            if let Err(e) = r1 {
                debug!(%e, "pc->phone stream copy ended");
            }
            let _ = tokio::time::timeout(Duration::from_secs(2), &mut phone_to_pc).await;
        }
        r2 = &mut phone_to_pc => {
            match r2 {
                Ok(true) => {
                    debug!("phone local adbd refused forwarded stream");
                }
                Ok(false) => {
                    let _ = tokio::time::timeout(Duration::from_millis(150), &mut pc_to_phone).await;
                }
                Err(e) => {
                    debug!(%e, "phone->pc stream copy ended");
                }
            }
        }
    }
    Ok(())
}

async fn run_control_loop(
    conn: Connection,
    mut send: iroh::endpoint::SendStream,
    mut recv: iroh::endpoint::RecvStream,
    status_tx: watch::Sender<PcTunnelStatus>,
    shutdown: Arc<Notify>,
    interval: Duration,
) -> Result<(), TunnelError> {
    let mut ticker = tokio::time::interval(interval);
    // First tick fires immediately; consume it because initial Ping/Pong just completed.
    ticker.tick().await;
    let mut seq: u64 = 0;

    loop {
        tokio::select! {
            _ = shutdown.notified() => break,
            _ = ticker.tick() => {
                seq += 1;
                let now_ms = unix_timestamp_ms();
                let ping = ControlMessage::Ping { seq, sent_at_ms: now_ms };
                if let Err(err) = write_control_message(&mut send, &ping).await {
                    debug!(%err, "failed sending heartbeat ping");
                    break;
                }
                let path = inspect_connection_path(&conn);
                status_tx.send_modify(|s| {
                    s.path = Some(path);
                });
            }
            incoming = read_control_message(&mut recv) => {
                match incoming {
                    Ok(Some(ControlMessage::Pong { sent_at_ms, telemetry, .. })) => {
                        let now_ms = unix_timestamp_ms();
                        let rtt = now_ms.saturating_sub(sent_at_ms);
                        let path = inspect_connection_path(&conn);
                        status_tx.send_modify(|s| {
                            s.app_rtt_ms = u32::try_from(rtt).ok();
                            s.telemetry = Some(telemetry);
                            s.path = Some(path);
                        });
                    }
                    Ok(Some(ControlMessage::TelemetryPush { telemetry })) => {
                        status_tx.send_modify(|s| {
                            s.telemetry = Some(telemetry);
                        });
                    }
                    Ok(Some(ControlMessage::EmergencyDisconnect { reason })) => {
                        warn!(%reason, "Received emergency disconnect from POCO F7");
                        status_tx.send_modify(|s| {
                            s.state = "disconnected".to_string();
                            s.last_message = Some(format!("Phone emergency disconnect: {reason}"));
                        });
                        conn.close(1u32.into(), b"emergency_disconnect_ack");
                        break;
                    }
                    Ok(Some(ControlMessage::Ping { .. })) => {}
                    Ok(None) => break,
                    Err(err) => {
                        debug!(%err, "control read error");
                        break;
                    }
                }
            }
        }
    }
    let _ = send.finish();
    Ok(())
}

fn unix_timestamp_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}
