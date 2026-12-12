//! Shared End-to-End Encrypted (E2EE) user-space tunnel core for POCO F7 remote control.
//!
//! Designed so that:
//! - **Windows 11 (non-admin)** uses [`TransportPolicy::StrictRelayOnly`] to route solely over
//!   outbound TLS 443 relays while exposing a `127.0.0.1` loopback proxy for `adb 37.x` and `scrcpy v5.x`.
//! - **POCO F7 (HyperOS 4 / Android 17 on 4G/5G)** runs [`PhoneTunnelServer`] via UniFFI Kotlin
//!   bindings, forwarding authorized streams to local `127.0.0.1:5555` (`adbd`) with zero-trust
//!   mutual Ed25519 authentication.

pub mod client;
pub mod endpoint;
pub mod error;
pub mod ffi;
pub mod identity;
pub mod protocol;
pub mod server;

uniffi::setup_scaffolding!();

pub use client::{PcTunnelClient, PcTunnelConfig, PcTunnelStatus};
pub use endpoint::{ConnectionPathInfo, PeerAllowlist};
pub use error::TunnelError;
pub use identity::{DeviceIdentity, TransportPolicy, generate_pairing_nonce, parse_endpoint_id};
pub use protocol::{
    ControlMessage, DeviceTelemetry, PAIRING_URI_PREFIX, PairingRole, PairingTicket, TUNNEL_ALPN,
    compute_sas_code,
};
pub use server::{PhoneServerConfig, PhoneServerStatus, PhoneTunnelServer, probe_local_adb};

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    #[test]
    fn identity_hex_roundtrip_and_sas_symmetry() {
        let pc = DeviceIdentity::generate();
        let phone = DeviceIdentity::generate();

        let restored = DeviceIdentity::from_hex(&pc.to_hex()).expect("hex roundtrip");
        assert_eq!(pc.endpoint_id(), restored.endpoint_id());

        let sas_pc = compute_sas_code(&pc.endpoint_id_string(), &phone.endpoint_id_string());
        let sas_phone = compute_sas_code(&phone.endpoint_id_string(), &pc.endpoint_id_string());
        assert_eq!(sas_pc.len(), 6);
        assert_eq!(sas_pc, sas_phone);
    }

    #[test]
    fn pairing_ticket_uri_roundtrip_and_validation() {
        let phone = DeviceIdentity::generate();
        let ticket = PairingTicket {
            version: 1,
            role: PairingRole::AndroidPhone,
            endpoint_id: phone.endpoint_id_string(),
            device_name: "POCO F7 (HyperOS 4)".to_string(),
            relay_url: Some("https://relay.example.com".to_string()),
            pairing_nonce: generate_pairing_nonce(),
            adb_port: 5555,
        };

        let uri = ticket.to_uri().expect("encode ticket");
        assert!(uri.starts_with(PAIRING_URI_PREFIX));

        let decoded = PairingTicket::from_uri(&uri).expect("decode ticket");
        assert_eq!(decoded, ticket);

        assert!(PairingTicket::from_uri("https://invalid.example").is_err());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn end_to_end_strict_relay_only_adb_tunnel_and_zero_trust_rejection() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        // 1. Spin up a completely offline local iroh relay server.
        let (relay_map, relay_url, _relay_guard) = iroh::test_utils::run_relay_server()
            .await
            .expect("spawn offline relay");

        // 2. Spin up a mock loopback `adbd` TCP echo server on the "phone" and count connections.
        let accepted_count = Arc::new(AtomicUsize::new(0));
        let accepted_count_clone = accepted_count.clone();
        let mock_adb_listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock adbd");
        let mock_adb_port = mock_adb_listener.local_addr().unwrap().port();
        let mock_adb_task = tokio::spawn(async move {
            while let Ok((mut sock, _)) = mock_adb_listener.accept().await {
                accepted_count_clone.fetch_add(1, Ordering::SeqCst);
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    loop {
                        match sock.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                if sock.write_all(&buf[..n]).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                });
            }
        });

        let pc_identity = DeviceIdentity::generate();
        let rogue_pc_identity = DeviceIdentity::generate();
        let phone_identity = DeviceIdentity::generate();

        // 3. Start PhoneTunnelServer allowing ONLY `pc_identity` (Zero-Trust).
        let phone_server = PhoneTunnelServer::start_isolated(
            PhoneServerConfig {
                identity: phone_identity.clone(),
                allowed_pc_ids: vec![pc_identity.endpoint_id_string()],
                local_adb_port: mock_adb_port,
                custom_relay_url: None,
                transport_policy: TransportPolicy::StrictRelayOnly,
                initial_telemetry: DeviceTelemetry {
                    device_model: "POCO F7".to_string(),
                    android_version: "Android 17 (API 37)".to_string(),
                    hyperos_version: "HyperOS 4.0".to_string(),
                    network_type: "5G".to_string(),
                    battery_percent: 88,
                    is_charging: false,
                    local_adb_ready: true,
                    adb_port: mock_adb_port,
                    recommend_uhid: true,
                },
            },
            relay_map.clone(),
        )
        .await
        .expect("start phone server");

        // 4. Verify unauthorized PC is rejected by AllowlistHook.
        let rogue_attempt = PcTunnelClient::connect_isolated(
            PcTunnelConfig {
                identity: rogue_pc_identity,
                target_phone_id: phone_identity.endpoint_id_string(),
                target_relay_url: Some(relay_url.to_string()),
                custom_relay_url: None,
                transport_policy: TransportPolicy::StrictRelayOnly,
                local_adb_port: 0,
                heartbeat_interval: Duration::from_secs(2),
            },
            relay_map.clone(),
        )
        .await;
        assert!(
            rogue_attempt.is_err(),
            "Unauthorized PC must be rejected by AllowlistHook"
        );

        // 5. Connect authorized Windows PC in StrictRelayOnly (Firewall UAC-free) mode.
        let pc_client = PcTunnelClient::connect_isolated(
            PcTunnelConfig {
                identity: pc_identity,
                target_phone_id: phone_identity.endpoint_id_string(),
                target_relay_url: Some(relay_url.to_string()),
                custom_relay_url: None,
                transport_policy: TransportPolicy::StrictRelayOnly,
                local_adb_port: 0,
                heartbeat_interval: Duration::from_millis(120),
            },
            relay_map,
        )
        .await
        .expect("connect trusted PC client");

        // Confirm proxy bound strictly on 127.0.0.1 loopback.
        assert!(pc_client.local_proxy_addr().ip().is_loopback());

        // 6. Verify bidirectional ADB stream forwarding over encrypted QUIC relay tunnel
        //    AND confirm multiple heartbeats / status() / probe_local_adb_now() NEVER open
        //    extra TCP probe connections to mock `adbd` while the ADB stream is live!
        let mut adb_conn = tokio::net::TcpStream::connect(pc_client.local_proxy_addr())
            .await
            .expect("connect local loopback proxy");
        let payload = b"CNXN\x00\x00\x00\x01host::poco-f7-android17-hyperos4";
        adb_conn.write_all(payload).await.expect("write payload");
        let mut echoed = vec![0u8; payload.len()];
        adb_conn.read_exact(&mut echoed).await.expect("read echo");
        assert_eq!(echoed, payload);

        // Keep `adb_conn` open across multiple heartbeat pings + status polls + safe probes.
        tokio::time::sleep(Duration::from_millis(450)).await;
        let _ = phone_server.status().await;
        assert!(phone_server.probe_local_adb_now().await);
        assert_eq!(
            accepted_count.load(Ordering::SeqCst),
            1,
            "Heartbeats and status checks must NEVER open extra TCP probes while ADB is active"
        );

        // Verify the live ADB stream is still completely intact after heartbeats.
        let payload2 = b"OPEN:shell:getprop ro.mi.os.version.name";
        adb_conn.write_all(payload2).await.expect("write second payload");
        let mut echoed2 = vec![0u8; payload2.len()];
        adb_conn.read_exact(&mut echoed2).await.expect("read second echo");
        assert_eq!(echoed2, payload2);
        drop(adb_conn);

        // 7. Verify heartbeat telemetry arrived from POCO F7.
        let status = pc_client.status();
        assert_eq!(status.state, "connected");
        let telemetry = status.telemetry.expect("telemetry received via Pong");
        assert_eq!(telemetry.device_model, "POCO F7");
        assert_eq!(telemetry.network_type, "5G");
        assert_eq!(telemetry.battery_percent, 88);
        assert!(telemetry.local_adb_ready);

        // 8. Verify phone emergency disconnect immediately severs the PC session.
        phone_server
            .emergency_disconnect("user_tapped_notification")
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(pc_client.status().state, "disconnected");

        pc_client.shutdown().await;
        phone_server.shutdown().await;
        mock_adb_task.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn refused_local_adbd_updates_client_telemetry_immediately() {
        let (relay_map, relay_url, _relay_guard) = iroh::test_utils::run_relay_server()
            .await
            .expect("spawn offline relay");

        // Obtain an unused localhost port where no adbd is listening.
        let ephemeral = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_adb_port = ephemeral.local_addr().unwrap().port();
        drop(ephemeral);

        let pc_identity = DeviceIdentity::generate();
        let phone_identity = DeviceIdentity::generate();

        let phone_server = PhoneTunnelServer::start_isolated(
            PhoneServerConfig {
                identity: phone_identity.clone(),
                allowed_pc_ids: vec![pc_identity.endpoint_id_string()],
                local_adb_port: closed_adb_port,
                custom_relay_url: None,
                transport_policy: TransportPolicy::StrictRelayOnly,
                initial_telemetry: DeviceTelemetry {
                    // Simulate stale cached `true` before adbd stopped.
                    local_adb_ready: true,
                    adb_port: closed_adb_port,
                    ..DeviceTelemetry::default()
                },
            },
            relay_map.clone(),
        )
        .await
        .expect("start phone server");

        let pc_client = PcTunnelClient::connect_isolated(
            PcTunnelConfig {
                identity: pc_identity,
                target_phone_id: phone_identity.endpoint_id_string(),
                target_relay_url: Some(relay_url.to_string()),
                custom_relay_url: None,
                transport_policy: TransportPolicy::StrictRelayOnly,
                local_adb_port: 0,
                heartbeat_interval: Duration::from_secs(5),
            },
            relay_map,
        )
        .await
        .expect("connect trusted PC client");

        // Attempt an ADB stream through the loopback proxy; phone should refuse and flip telemetry to false.
        let mut adb_conn = tokio::net::TcpStream::connect(pc_client.local_proxy_addr())
            .await
            .expect("connect local loopback proxy");
        let _ = adb_conn.write_all(b"CNXN").await;
        let mut buf = [0u8; 16];
        let n = adb_conn.read(&mut buf).await.unwrap_or(0);
        assert_eq!(n, 0, "stream should close when phone adbd refuses connection");

        tokio::time::sleep(Duration::from_millis(150)).await;
        let tel = pc_client
            .status()
            .telemetry
            .expect("telemetry present after refusal");
        assert!(
            !tel.local_adb_ready,
            "local_adb_ready should flip to false immediately on adbd refusal"
        );

        pc_client.shutdown().await;
        phone_server.shutdown().await;
    }
}
