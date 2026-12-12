//! Tauri v2 IPC commands connecting the React UI to `tunnel-core` and `scrcpy v5.1`.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, State};
use tokio::sync::Mutex;
use tunnel_core::{
    DeviceIdentity, PairingRole, PairingTicket, PcTunnelClient, PcTunnelConfig, PcTunnelStatus,
    compute_sas_code, generate_pairing_nonce,
};

use crate::binaries::{EnvironmentDiagnostics, collect_diagnostics, resolve_binaries};
use crate::scrcpy_runner::{
    ManagedScrcpyProcess, ScrcpySessionStatus, adb_connect_loopback, adb_disconnect_loopback,
    adb_enable_tcpip_via_usb, adb_enable_tcpip_via_wifi, adb_send_keyevent,
};
use crate::storage::{AppSettings, InputMode, PairedPhone, PersistedConfig, PortableStorage};

const MAX_LOG_ENTRIES: usize = 200;

/// Full reactive state snapshot returned to the frontend.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppStateSnapshot {
    pub pc_endpoint_id: String,
    pub settings: AppSettings,
    pub paired_phones: Vec<PairedPhone>,
    pub selected_phone_id: Option<String>,
    pub tunnel_status: Option<PcTunnelStatus>,
    pub scrcpy_status: ScrcpySessionStatus,
    pub logs: Vec<String>,
}

/// QR pairing bundle generated for the POCO F7 companion APK to scan.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PcPairingPayload {
    pub uri: String,
    pub pc_endpoint_id: String,
    pub device_name: String,
}

/// Shared Tauri application state.
pub struct AppState {
    pub storage: PortableStorage,
    pub identity: DeviceIdentity,
    pub config: Mutex<PersistedConfig>,
    pub tunnel: Mutex<Option<PcTunnelClient>>,
    pub scrcpy: ManagedScrcpyProcess,
    pub logs: Arc<Mutex<VecDeque<String>>>,
}

impl AppState {
    pub fn initialize() -> anyhow::Result<Self> {
        let storage = PortableStorage::init()?;
        let identity = storage.load_or_create_identity()?;
        let config = storage.load_config();
        let mut initial_logs = VecDeque::with_capacity(MAX_LOG_ENTRIES);
        initial_logs.push_back(format!(
            "[init] POCO Remote ready (non-admin portable={}, PC ID={}...)",
            storage.is_portable_mode(),
            &identity.endpoint_id_string()[..12.min(identity.endpoint_id_string().len())]
        ));

        Ok(Self {
            storage,
            identity,
            config: Mutex::new(config),
            tunnel: Mutex::new(None),
            scrcpy: ManagedScrcpyProcess::default(),
            logs: Arc::new(Mutex::new(initial_logs)),
        })
    }

    pub async fn push_log(&self, line: impl Into<String>) {
        let entry = line.into();
        let mut guard = self.logs.lock().await;
        if guard.len() >= MAX_LOG_ENTRIES {
            guard.pop_front();
        }
        guard.push_back(entry);
    }
}

#[tauri::command]
pub async fn get_app_state(state: State<'_, AppState>) -> Result<AppStateSnapshot, String> {
    let cfg = state.config.lock().await.clone();
    let tunnel_status = state
        .tunnel
        .lock()
        .await
        .as_ref()
        .map(|client| client.status());
    let scrcpy_status = state.scrcpy.status().await;
    let logs: Vec<String> = state.logs.lock().await.iter().cloned().collect();

    Ok(AppStateSnapshot {
        pc_endpoint_id: state.identity.endpoint_id_string(),
        settings: cfg.settings,
        paired_phones: cfg.paired_phones,
        selected_phone_id: cfg.selected_phone_id,
        tunnel_status,
        scrcpy_status,
        logs,
    })
}

#[tauri::command]
pub async fn get_environment_diagnostics(
    state: State<'_, AppState>,
) -> Result<EnvironmentDiagnostics, String> {
    Ok(collect_diagnostics(&state.storage))
}

#[tauri::command]
pub async fn create_pc_pairing_qr(
    state: State<'_, AppState>,
    device_name: Option<String>,
) -> Result<PcPairingPayload, String> {
    let name = device_name
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Windows 11 PC".to_string());
    let cfg = state.config.lock().await.clone();
    let ticket = PairingTicket {
        version: 1,
        role: PairingRole::DesktopPc,
        endpoint_id: state.identity.endpoint_id_string(),
        device_name: name.clone(),
        relay_url: cfg.settings.custom_relay_url,
        pairing_nonce: generate_pairing_nonce(),
        adb_port: 5555,
    };
    let uri = ticket.to_uri().map_err(|e| e.to_string())?;
    Ok(PcPairingPayload {
        uri,
        pc_endpoint_id: state.identity.endpoint_id_string(),
        device_name: name,
    })
}

#[tauri::command]
pub async fn import_phone_pairing_ticket(
    state: State<'_, AppState>,
    ticket_uri: String,
) -> Result<PairedPhone, String> {
    let ticket = PairingTicket::from_uri(&ticket_uri).map_err(|e| e.to_string())?;
    let sas_code = compute_sas_code(&state.identity.endpoint_id_string(), &ticket.endpoint_id);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let phone = PairedPhone {
        endpoint_id: ticket.endpoint_id.clone(),
        device_name: ticket.device_name,
        relay_url: ticket.relay_url,
        adb_port: ticket.adb_port,
        sas_code,
        paired_at_unix: now,
    };

    let mut cfg = state.config.lock().await;
    cfg.paired_phones
        .retain(|p| p.endpoint_id != phone.endpoint_id);
    cfg.paired_phones.push(phone.clone());
    cfg.selected_phone_id = Some(phone.endpoint_id.clone());
    state
        .storage
        .save_config(&cfg)
        .map_err(|e| format!("failed saving config: {e}"))?;

    state
        .push_log(format!(
            "[pair] Registered {} (SAS verification code: {})",
            phone.device_name, phone.sas_code
        ))
        .await;

    Ok(phone)
}

#[tauri::command]
pub async fn remove_paired_phone(
    state: State<'_, AppState>,
    endpoint_id: String,
) -> Result<(), String> {
    let mut cfg = state.config.lock().await;
    cfg.paired_phones.retain(|p| p.endpoint_id != endpoint_id);
    if cfg.selected_phone_id.as_deref() == Some(endpoint_id.as_str()) {
        cfg.selected_phone_id = cfg.paired_phones.first().map(|p| p.endpoint_id.clone());
    }
    state
        .storage
        .save_config(&cfg)
        .map_err(|e| format!("failed saving config: {e}"))?;
    Ok(())
}

#[tauri::command]
pub async fn select_paired_phone(
    state: State<'_, AppState>,
    endpoint_id: String,
) -> Result<(), String> {
    let mut cfg = state.config.lock().await;
    if !cfg
        .paired_phones
        .iter()
        .any(|p| p.endpoint_id == endpoint_id)
    {
        return Err("specified phone is not paired".to_string());
    }
    cfg.selected_phone_id = Some(endpoint_id);
    state
        .storage
        .save_config(&cfg)
        .map_err(|e| format!("failed saving config: {e}"))?;
    Ok(())
}

#[tauri::command]
pub async fn update_settings(
    state: State<'_, AppState>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    let mut cfg = state.config.lock().await;
    cfg.settings = settings.clone();
    state
        .storage
        .save_config(&cfg)
        .map_err(|e| format!("failed saving settings: {e}"))?;
    Ok(settings)
}

#[tauri::command]
pub async fn connect_tunnel(
    app: AppHandle,
    state: State<'_, AppState>,
    phone_endpoint_id: Option<String>,
) -> Result<PcTunnelStatus, String> {
    let (target_phone, settings) = {
        let cfg = state.config.lock().await;
        let target_id = phone_endpoint_id
            .or_else(|| cfg.selected_phone_id.clone())
            .ok_or_else(|| "ペアリング済みの POCO F7 が選択されていません".to_string())?;
        let phone = cfg
            .paired_phones
            .iter()
            .find(|p| p.endpoint_id == target_id)
            .cloned()
            .ok_or_else(|| "指定された端末が登録されていません".to_string())?;
        (phone, cfg.settings.clone())
    };

    // Disconnect any previous tunnel cleanly.
    if let Some(prev) = state.tunnel.lock().await.take() {
        prev.shutdown().await;
    }

    state
        .push_log(format!(
            "[tunnel] Connecting to {} (policy={:?})...",
            target_phone.device_name, settings.transport_policy
        ))
        .await;

    let client = PcTunnelClient::connect(PcTunnelConfig {
        identity: state.identity.clone(),
        target_phone_id: target_phone.endpoint_id.clone(),
        target_relay_url: target_phone.relay_url.clone(),
        custom_relay_url: settings.custom_relay_url.clone(),
        transport_policy: settings.transport_policy,
        local_adb_port: 0,
        heartbeat_interval: Duration::from_secs(2),
    })
    .await
    .map_err(|e| format!("トンネル接続失敗: {e}"))?;

    let initial_status = client.status();
    let mut status_rx = client.subscribe_status();
    let proxy_addr = client.local_proxy_addr().to_string();

    state
        .push_log(format!(
            "[tunnel] Connected! Loopback proxy listening on {proxy_addr} (zero Firewall UAC)"
        ))
        .await;

    // Forward live tunnel status updates to the React UI.
    let app_clone = app.clone();
    tokio::spawn(async move {
        while status_rx.changed().await.is_ok() {
            let snapshot = status_rx.borrow().clone();
            let _ = app_clone.emit("tunnel-status", &snapshot);
        }
    });

    *state.tunnel.lock().await = Some(client);
    let _ = app.emit("tunnel-status", &initial_status);
    Ok(initial_status)
}

#[tauri::command]
pub async fn disconnect_tunnel(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<(), String> {
    state.scrcpy.stop().await;

    let prev = state.tunnel.lock().await.take();
    if let Some(client) = prev {
        let proxy_addr = client.local_proxy_addr().to_string();
        let enable_mdns = state.config.lock().await.settings.enable_adb_mdns;
        if let Some(adb_path) = resolve_binaries().adb_path {
            adb_disconnect_loopback(
                &adb_path,
                state.storage.adb_home_dir(),
                enable_mdns,
                &proxy_addr,
            )
            .await;
        }
        client.shutdown().await;
        state
            .push_log("[tunnel] Disconnected cleanly".to_string())
            .await;
    }

    let _ = app.emit("tunnel-status", Option::<PcTunnelStatus>::None);
    Ok(())
}

#[tauri::command]
pub async fn launch_scrcpy(
    app: AppHandle,
    state: State<'_, AppState>,
    force_uhid: Option<bool>,
) -> Result<ScrcpySessionStatus, String> {
    let proxy_addr = {
        let guard = state.tunnel.lock().await;
        let client = guard.as_ref().ok_or_else(|| {
            "先に POCO F7 への暗号化トンネルを接続してください".to_string()
        })?;
        client.local_proxy_addr().to_string()
    };

    let bins = resolve_binaries();
    let adb_path = bins.adb_path.ok_or_else(|| {
        "adb (Platform-Tools 37.x) が見つかりません。bin/ フォルダを確認してください".to_string()
    })?;
    let scrcpy_path = bins.scrcpy_path.ok_or_else(|| {
        "scrcpy v5.1 が見つかりません。bin/ フォルダを確認してください".to_string()
    })?;

    let mut settings = state.config.lock().await.settings.clone();
    if force_uhid == Some(true) {
        settings.input_mode = InputMode::Uhid;
    }

    state
        .push_log(format!("[adb] Connecting to loopback proxy {proxy_addr}..."))
        .await;

    let adb_msg = match adb_connect_loopback(
        &adb_path,
        state.storage.adb_home_dir(),
        settings.enable_adb_mdns,
        &proxy_addr,
    )
    .await
    {
        Ok(msg) => msg,
        Err(err) => {
            if err.starts_with("ADB_UNAUTHORIZED:") {
                state.push_log(format!("[adb] {err}")).await;
                return Err(err);
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
            let phone_adb_ready = {
                let guard = state.tunnel.lock().await;
                guard
                    .as_ref()
                    .and_then(|c| c.status().telemetry)
                    .map(|t| t.local_adb_ready)
            };
            if phone_adb_ready == Some(false) {
                let msg = format!(
                    "LOCAL_ADB_STOPPED: E2EE トンネルは接続済みですが、POCO F7 側の「ローカル ADB (127.0.0.1:5555)」が停止中（接続拒否）です。上の「ADB 5555 有効化 (PS不要)」ボタンから USB または一時 Wi-Fi で有効化し、開発者向けオプションの「USB デバッグ」を ON のままにしてください。（詳細: {err}）"
                );
                state.push_log(format!("[adb] {msg}")).await;
                return Err(msg);
            }
            state.push_log(format!("[adb] {err}")).await;
            return Err(err);
        }
    };
    state.push_log(format!("[adb] {adb_msg}")).await;

    let logs_arc = state.logs.clone();
    let app_for_log = app.clone();
    let app_for_exit = app.clone();
    let status = state
        .scrcpy
        .spawn(
            &scrcpy_path,
            Some(&adb_path),
            state.storage.adb_home_dir(),
            &proxy_addr,
            &settings,
            move |line, is_hyperos_err, is_uhid_err| {
                let logs_inner = logs_arc.clone();
                let app_inner = app_for_log.clone();
                let line_clone = line.clone();
                tokio::spawn(async move {
                    let mut guard = logs_inner.lock().await;
                    if guard.len() >= MAX_LOG_ENTRIES {
                        guard.pop_front();
                    }
                    guard.push_back(line_clone.clone());
                    let _ = app_inner.emit("scrcpy-log", &line_clone);
                    if is_hyperos_err {
                        let _ = app_inner.emit("hyperos-inject-error", &line_clone);
                    }
                    if is_uhid_err {
                        let _ = app_inner.emit("uhid-input-error", &line_clone);
                    }
                });
            },
            move |updated_status| {
                let _ = app_for_exit.emit("scrcpy-status", &updated_status);
            },
        )
        .await?;

    let _ = app.emit("scrcpy-status", &status);
    Ok(status)
}

#[tauri::command]
pub async fn send_remote_key(
    state: State<'_, AppState>,
    keycode: u16,
) -> Result<String, String> {
    let proxy_addr = {
        let guard = state.tunnel.lock().await;
        let client = guard.as_ref().ok_or_else(|| {
            "先に POCO F7 への暗号化トンネルを接続してください".to_string()
        })?;
        client.local_proxy_addr().to_string()
    };
    let bins = resolve_binaries();
    let adb_path = bins.adb_path.ok_or_else(|| {
        "adb (Platform-Tools 37.x) が見つかりません。bin/ フォルダを確認してください".to_string()
    })?;
    let enable_mdns = state.config.lock().await.settings.enable_adb_mdns;
    let res = adb_send_keyevent(
        &adb_path,
        state.storage.adb_home_dir(),
        enable_mdns,
        &proxy_addr,
        keycode,
    )
    .await?;
    state.push_log(format!("[remote] {res}")).await;
    Ok(res)
}

#[tauri::command]
pub async fn enable_phone_adb_usb(
    state: State<'_, AppState>,
    port: Option<u16>,
) -> Result<String, String> {
    let bins = resolve_binaries();
    let adb_path = bins.adb_path.ok_or_else(|| {
        "adb.exe (Platform-Tools 37.x) が見つかりません。bin/ フォルダを確認してください"
            .to_string()
    })?;
    let enable_mdns = state.config.lock().await.settings.enable_adb_mdns;
    let target_port = port.unwrap_or(5555);

    state
        .push_log(format!(
            "[setup] USB 経由で POCO F7 のローカル ADB (ポート {target_port}) を有効化中..."
        ))
        .await;
    let msg = adb_enable_tcpip_via_usb(
        &adb_path,
        state.storage.adb_home_dir(),
        enable_mdns,
        target_port,
    )
    .await?;
    state.push_log(format!("[setup] {msg}")).await;
    Ok(msg)
}

#[tauri::command]
pub async fn enable_phone_adb_wifi(
    state: State<'_, AppState>,
    pair_addr: Option<String>,
    pair_code: Option<String>,
    connect_addr: String,
    port: Option<u16>,
) -> Result<String, String> {
    let bins = resolve_binaries();
    let adb_path = bins.adb_path.ok_or_else(|| {
        "adb.exe (Platform-Tools 37.x) が見つかりません。bin/ フォルダを確認してください"
            .to_string()
    })?;
    let enable_mdns = state.config.lock().await.settings.enable_adb_mdns;
    let target_port = port.unwrap_or(5555);

    state
        .push_log(format!(
            "[setup] 一時 Wi-Fi 経由でローカル ADB (ポート {target_port}) を有効化中 ({connect_addr})..."
        ))
        .await;
    let msg = adb_enable_tcpip_via_wifi(
        &adb_path,
        state.storage.adb_home_dir(),
        enable_mdns,
        pair_addr.as_deref(),
        pair_code.as_deref(),
        &connect_addr,
        target_port,
    )
    .await?;
    state.push_log(format!("[setup] {msg}")).await;
    Ok(msg)
}

#[tauri::command]
pub async fn stop_scrcpy(
    app: AppHandle,
    state: State<'_, AppState>,
) -> Result<ScrcpySessionStatus, String> {
    state.scrcpy.stop().await;
    state
        .push_log("[scrcpy] Mirroring session stopped".to_string())
        .await;
    let st = state.scrcpy.status().await;
    let _ = app.emit("scrcpy-status", &st);
    Ok(st)
}
