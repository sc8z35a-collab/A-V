//! Manages `adb 37.x` loopback connections and `scrcpy v5.1` hardware-decoded mirroring sessions
//! with HyperOS 4 `INJECT_EVENTS` detection and UHID support.

use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::Mutex;
use tracing::{info, warn};

use crate::storage::{AppSettings, InputMode, VideoCodec, VideoPreset};

/// Status of the active `scrcpy v5.1` window process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrcpySessionStatus {
    pub running: bool,
    pub serial: Option<String>,
    pub input_mode: InputMode,
    pub hyperos_inject_error_detected: bool,
    pub uhid_error_detected: bool,
    pub last_args: Vec<String>,
}

impl Default for ScrcpySessionStatus {
    fn default() -> Self {
        Self {
            running: false,
            serial: None,
            input_mode: InputMode::SdkTouch,
            hyperos_inject_error_detected: false,
            uhid_error_detected: false,
            last_args: Vec::new(),
        }
    }
}

/// Builds deterministic, Windows 11 & HyperOS 4 optimized CLI arguments for `scrcpy v5.1`.
pub fn build_scrcpy_args(serial: &str, settings: &AppSettings) -> Vec<String> {
    let mut args = vec![
        "-s".to_string(),
        serial.to_string(),
        // CRITICAL for Windows non-admin / zero Firewall UAC: use `adb forward` instead of `adb reverse`.
        "--force-adb-forward".to_string(),
        "--window-title=POCO F7 Remote (HyperOS 4 / Android 17)".to_string(),
    ];

    let (codec, max_size, max_fps, bit_rate_mbps) = resolve_video_params(settings);

    let codec_flag = match codec {
        VideoCodec::H265 => "h265",
        VideoCodec::Av1 => "av1",
        VideoCodec::H264 => "h264",
    };
    args.push(format!("--video-codec={codec_flag}"));

    if max_size > 0 {
        args.push(format!("--max-size={max_size}"));
    }
    if max_fps > 0 {
        args.push(format!("--max-fps={max_fps}"));
    }
    if bit_rate_mbps > 0 {
        args.push(format!("--video-bit-rate={bit_rate_mbps}M"));
    }

    // Request short 2-second keyframe interval for quick visual recovery over cellular/relay links.
    // (scrcpy v5.1 already sets MediaFormat KEY_PRIORITY=0 and KEY_LATENCY=1 internally.)
    args.push("--video-codec-options=i-frame-interval=2".to_string());

    // scrcpy v5.1 enables GPU hardware decoding (`--hwdec=auto`) by default; disable explicitly if unchecked.
    if !settings.hardware_decoding {
        args.push("--hwdec=disabled".to_string());
    }

    // HyperOS 4 input handling:
    // - SdkTouch: direct 1:1 click/swipe (requires "USB debugging (Security settings)" ON on HyperOS 4);
    //   `--no-mouse-hover` avoids spamming hundreds of hover packets over the tunnel.
    // - Uhid: kernel `/dev/uhid` relative mouse/keyboard (works without Security Settings toggle).
    match settings.input_mode {
        InputMode::Uhid => {
            args.push("--mouse=uhid".to_string());
            args.push("--keyboard=uhid".to_string());
        }
        InputMode::SdkTouch => {
            args.push("--mouse=sdk".to_string());
            args.push("--keyboard=sdk".to_string());
            args.push("--no-mouse-hover".to_string());
        }
    }

    if settings.enable_audio {
        args.push("--audio-codec=opus".to_string());
        args.push("--audio-bit-rate=64K".to_string());
    } else {
        args.push("--no-audio".to_string());
    }

    if settings.turn_screen_off {
        args.push("--turn-screen-off".to_string());
    }
    if settings.stay_awake {
        args.push("--stay-awake".to_string());
    }

    // Android 17 + scrcpy v5.1 virtual display mode (`--vd-name` introduced in v5.1).
    if settings.virtual_display {
        args.push("--new-display=1920x1080/240".to_string());
        args.push("--vd-name=PocoRemote".to_string());
    }

    args
}

fn resolve_video_params(settings: &AppSettings) -> (VideoCodec, u16, u16, u16) {
    match settings.video_preset {
        VideoPreset::ZeroLag => (VideoCodec::H264, 960, 60, 2),
        VideoPreset::MobileLowLatency => (VideoCodec::H264, 1280, 60, 3),
        VideoPreset::MobileBalanced => (VideoCodec::H264, 1440, 60, 4),
        VideoPreset::PocoF7HighRefresh120 => (VideoCodec::H265, 1600, 120, 8),
        VideoPreset::Av1DataSaver => (VideoCodec::Av1, 1080, 60, 2),
        VideoPreset::Custom => (
            settings.video_codec,
            settings.max_size,
            settings.max_fps,
            settings.video_bit_rate_mbps,
        ),
    }
}

/// Applies portable, zero-firewall-UAC environment variables to an `adb` or `scrcpy` command.
pub fn configure_portable_env(cmd: &mut Command, adb_home: &Path, enable_adb_mdns: bool) {
    cmd.env("ANDROID_USER_HOME", adb_home);
    // Keep ADB_MDNS=0 by default to prevent Windows Defender Firewall UDP 5353 UAC popups.
    cmd.env("ADB_MDNS", if enable_adb_mdns { "1" } else { "0" });
    #[cfg(target_os = "windows")]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
}

/// Ensures the local loopback `adb` daemon (`127.0.0.1:5037`) is running before issuing commands.
pub async fn adb_ensure_server(
    adb_path: &Path,
    adb_home: &Path,
    enable_adb_mdns: bool,
) -> Result<(), String> {
    let mut cmd = Command::new(adb_path);
    cmd.arg("start-server");
    configure_portable_env(&mut cmd, adb_home, enable_adb_mdns);
    let output = cmd
        .output()
        .await
        .map_err(|e| format!("adb start-server の起動に失敗しました: {e}"))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!("adb start-server エラー: {}", stderr.trim()));
    }
    Ok(())
}

/// Queries `adb devices` for the current state of `serial` (e.g., `"device"`, `"unauthorized"`, `"offline"`).
async fn query_adb_device_state(
    adb_path: &Path,
    adb_home: &Path,
    enable_adb_mdns: bool,
    serial: &str,
) -> Option<String> {
    let mut cmd = Command::new(adb_path);
    cmd.arg("devices");
    configure_portable_env(&mut cmd, adb_home, enable_adb_mdns);
    let output = cmd.output().await.ok()?;
    let devices = parse_adb_devices_output(&String::from_utf8_lossy(&output.stdout));
    devices
        .into_iter()
        .find(|(s, _)| s == serial)
        .map(|(_, st)| st)
}

/// Runs `adb connect <loopback_addr>` through the encrypted loopback tunnel with startup retry
/// and RSA authorization (`unauthorized`) / stale `offline` state inspection.
pub async fn adb_connect_loopback(
    adb_path: &Path,
    adb_home: &Path,
    enable_adb_mdns: bool,
    loopback_addr: &str,
) -> Result<String, String> {
    adb_ensure_server(adb_path, adb_home, enable_adb_mdns).await?;

    let mut last_msg = String::new();
    for attempt in 1..=2 {
        let mut cmd = Command::new(adb_path);
        cmd.args(["connect", loopback_addr]);
        configure_portable_env(&mut cmd, adb_home, enable_adb_mdns);

        let output = cmd
            .output()
            .await
            .map_err(|e| format!("failed launching adb: {e}"))?;
        let combined = format!(
            "{} {}",
            String::from_utf8_lossy(&output.stdout).trim(),
            String::from_utf8_lossy(&output.stderr).trim()
        )
        .trim()
        .to_string();

        if combined.contains("failed to authenticate") {
            return Err(
                "ADB_UNAUTHORIZED: POCO F7 の画面に表示された「USB デバッグを許可しますか？」で「常に許可」にチェックを入れて「許可」をタップしてから、もう一度「リモート画面を起動」を押してください。"
                    .to_string(),
            );
        }

        let ok = output.status.success()
            && !combined.contains("cannot connect")
            && !combined.contains("failed to connect")
            && (combined.contains("connected to") || combined.contains("already connected"));
        if ok {
            match query_adb_device_state(adb_path, adb_home, enable_adb_mdns, loopback_addr)
                .await
                .as_deref()
            {
                Some("unauthorized") => {
                    return Err(
                        "ADB_UNAUTHORIZED: POCO F7 の画面に表示された「USB デバッグを許可しますか？」で「常に許可」にチェックを入れて「許可」をタップしてから、もう一度「リモート画面を起動」を押してください。"
                            .to_string(),
                    );
                }
                Some("offline") if attempt == 1 => {
                    adb_disconnect_loopback(adb_path, adb_home, enable_adb_mdns, loopback_addr)
                        .await;
                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                    last_msg = format!("{combined} (device offline)");
                    continue;
                }
                _ => return Ok(combined),
            }
        }
        last_msg = combined;
        if attempt == 1 {
            tokio::time::sleep(std::time::Duration::from_millis(450)).await;
        }
    }

    Err(format!(
        "ADB接続に失敗しました ({last_msg})。POCO F7 側の「ローカル ADB (127.0.0.1:5555)」が稼働中になっているか確認してください。"
    ))
}

/// Runs `adb disconnect <loopback_addr>` cleanly during shutdown.
pub async fn adb_disconnect_loopback(
    adb_path: &Path,
    adb_home: &Path,
    enable_adb_mdns: bool,
    loopback_addr: &str,
) {
    let mut cmd = Command::new(adb_path);
    cmd.args(["disconnect", loopback_addr]);
    configure_portable_env(&mut cmd, adb_home, enable_adb_mdns);
    let _ = cmd.output().await;
}

/// Parses `adb devices` stdout into `(serial, state)` pairs.
pub fn parse_adb_devices_output(stdout: &str) -> Vec<(String, String)> {
    stdout
        .lines()
        .filter_map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty()
                || trimmed.starts_with('*')
                || trimmed.starts_with("List of devices")
            {
                return None;
            }
            let mut parts = trimmed.split_whitespace();
            let serial = parts.next()?.to_string();
            let state = parts.next()?.to_string();
            Some((serial, state))
        })
        .collect()
}

/// Enables `adb tcpip <port>` directly over USB without requiring PowerShell or cmd.exe.
pub async fn adb_enable_tcpip_via_usb(
    adb_path: &Path,
    adb_home: &Path,
    enable_adb_mdns: bool,
    port: u16,
) -> Result<String, String> {
    if port < 1024 {
        return Err("ポート番号は 1024〜65535 の範囲で指定してください".to_string());
    }
    adb_ensure_server(adb_path, adb_home, enable_adb_mdns).await?;

    let mut usb_devices: Vec<(String, String)> = Vec::new();
    for attempt in 1..=2 {
        let mut list_cmd = Command::new(adb_path);
        list_cmd.arg("devices");
        configure_portable_env(&mut list_cmd, adb_home, enable_adb_mdns);
        let list_out = list_cmd
            .output()
            .await
            .map_err(|e| format!("adb devices の実行に失敗しました: {e}"))?;
        let devices = parse_adb_devices_output(&String::from_utf8_lossy(&list_out.stdout));
        usb_devices = devices
            .into_iter()
            .filter(|(serial, _)| !serial.starts_with("127.0.0.1:") && !serial.contains(':'))
            .collect();
        if !usb_devices.is_empty() || attempt == 2 {
            break;
        }
        // Allow newly started adb daemon a brief moment to finish USB enumeration on Windows.
        tokio::time::sleep(std::time::Duration::from_millis(600)).await;
    }

    if usb_devices.is_empty() {
        return Err(
            "USB接続された POCO F7 が見つかりません。データ転送対応ケーブルで接続し、POCO F7 の開発者向けオプションで「USB デバッグ」を ON にしてください。"
                .to_string(),
        );
    }

    if let Some((serial, _)) = usb_devices.iter().find(|(_, st)| st == "unauthorized") {
        return Err(format!(
            "端末 ({serial}) が未承認 (unauthorized) です。POCO F7 の画面に表示されている「USB デバッグを許可しますか？」で「常に許可」→「許可」をタップしてから再実行してください。"
        ));
    }

    let (target_serial, _) = usb_devices
        .iter()
        .find(|(_, st)| st == "device")
        .ok_or_else(|| {
            "USB端末がオフライン状態です。USBケーブルを挿し直してから再実行してください。"
                .to_string()
        })?;

    let mut tcpip_cmd = Command::new(adb_path);
    tcpip_cmd.args(["-s", target_serial, "tcpip", &port.to_string()]);
    configure_portable_env(&mut tcpip_cmd, adb_home, enable_adb_mdns);
    let tcpip_out = tcpip_cmd
        .output()
        .await
        .map_err(|e| format!("adb tcpip 実行エラー: {e}"))?;

    let combined = format!(
        "{} {}",
        String::from_utf8_lossy(&tcpip_out.stdout).trim(),
        String::from_utf8_lossy(&tcpip_out.stderr).trim()
    )
    .trim()
    .to_string();

    if !tcpip_out.status.success() || combined.contains("error:") {
        return Err(format!("adb tcpip {port} に失敗しました: {combined}"));
    }

    Ok(format!(
        "USB 経由で端末 ({target_serial}) のローカル ADB (ポート {port}) を有効化しました ({combined})。USB ケーブルを抜いて 4G/5G で接続できます！（※ 開発者向けオプションの「USB デバッグ」は ON のままにしてください）"
    ))
}

/// Enables `adb tcpip <port>` over temporary Wi-Fi Wireless Debugging without PowerShell or cmd.exe.
pub async fn adb_enable_tcpip_via_wifi(
    adb_path: &Path,
    adb_home: &Path,
    enable_adb_mdns: bool,
    pair_addr: Option<&str>,
    pair_code: Option<&str>,
    connect_addr: &str,
    port: u16,
) -> Result<String, String> {
    let connect_trimmed = connect_addr.trim();
    if connect_trimmed.is_empty() || !connect_trimmed.contains(':') {
        return Err(
            "ワイヤレスデバッグの「IP アドレスとポート」（例: 192.168.1.25:38421）を入力してください。"
                .to_string(),
        );
    }
    if port < 1024 {
        return Err("ポート番号は 1024〜65535 の範囲で指定してください".to_string());
    }

    adb_ensure_server(adb_path, adb_home, enable_adb_mdns).await?;

    let paired_now = match (
        pair_addr.map(str::trim).filter(|s| !s.is_empty()),
        pair_code.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(p_addr), Some(p_code)) => {
            if !p_addr.contains(':') {
                return Err("ペアリング用 IP:ポート の形式が正しくありません（例: 192.168.1.25:41234）".to_string());
            }
            let mut pair_cmd = Command::new(adb_path);
            pair_cmd.args(["pair", p_addr, p_code]);
            configure_portable_env(&mut pair_cmd, adb_home, enable_adb_mdns);
            let pair_out = pair_cmd
                .output()
                .await
                .map_err(|e| format!("adb pair 実行エラー: {e}"))?;
            let pair_msg = format!(
                "{} {}",
                String::from_utf8_lossy(&pair_out.stdout).trim(),
                String::from_utf8_lossy(&pair_out.stderr).trim()
            )
            .trim()
            .to_string();
            if !pair_out.status.success()
                || pair_msg.contains("Failed")
                || pair_msg.contains("error:")
            {
                return Err(format!("ワイヤレスデバッグのペアリングに失敗しました: {pair_msg}"));
            }
            true
        }
        _ => false,
    };

    // Step 2: Connect to the phone's Wireless Debugging main IP:port.
    let mut conn_cmd = Command::new(adb_path);
    conn_cmd.args(["connect", connect_trimmed]);
    configure_portable_env(&mut conn_cmd, adb_home, enable_adb_mdns);
    let conn_out = conn_cmd
        .output()
        .await
        .map_err(|e| format!("adb connect 実行エラー: {e}"))?;
    let conn_msg = format!(
        "{} {}",
        String::from_utf8_lossy(&conn_out.stdout).trim(),
        String::from_utf8_lossy(&conn_out.stderr).trim()
    )
    .trim()
    .to_string();
    if !conn_out.status.success()
        || conn_msg.contains("cannot connect")
        || conn_msg.contains("failed to connect")
        || conn_msg.contains("failed to authenticate")
    {
        let hint = if paired_now {
            "PC と POCO F7 が一時的に同じ Wi-Fi に接続されているか確認してください。"
        } else {
            "初回は上の「ペアリング用 IP:ポート」と「6 桁ペアリングコード」も入力し、PC と同じ Wi-Fi に一時接続してから実行してください。"
        };
        return Err(format!("一時 Wi-Fi ADB 接続に失敗しました ({conn_msg})。{hint}"));
    }

    // Step 3: Switch phone adbd into loopback-reachable TCP 5555 mode.
    let mut tcpip_cmd = Command::new(adb_path);
    tcpip_cmd.args(["-s", connect_trimmed, "tcpip", &port.to_string()]);
    configure_portable_env(&mut tcpip_cmd, adb_home, enable_adb_mdns);
    let tcpip_out = tcpip_cmd
        .output()
        .await
        .map_err(|e| format!("adb tcpip 実行エラー: {e}"))?;
    let tcpip_msg = format!(
        "{} {}",
        String::from_utf8_lossy(&tcpip_out.stdout).trim(),
        String::from_utf8_lossy(&tcpip_out.stderr).trim()
    )
    .trim()
    .to_string();

    // Cleanly disconnect the temporary LAN ADB session.
    adb_disconnect_loopback(adb_path, adb_home, enable_adb_mdns, connect_trimmed).await;

    if !tcpip_out.status.success() || tcpip_msg.contains("error:") {
        return Err(format!("adb tcpip {port} に失敗しました: {tcpip_msg}"));
    }

    Ok(format!(
        "一時 Wi-Fi 経由でローカル ADB (ポート {port}) を有効化しました ({tcpip_msg})。重要: Wi-Fi を切った後もポート {port} を維持するため、開発者向けオプションの「USB デバッグ」も必ず ON のままにしてください！"
    ))
}

/// Sends an Android hardware keyevent (`HOME=3`, `BACK=4`, `POWER=26`, `VOL+=24`, `VOL-=25`, `APP_SWITCH=187`)
/// over the encrypted loopback ADB tunnel and surfaces Xiaomi `INJECT_EVENTS` blocks immediately.
pub async fn adb_send_keyevent(
    adb_path: &Path,
    adb_home: &Path,
    enable_adb_mdns: bool,
    loopback_addr: &str,
    keycode: u16,
) -> Result<String, String> {
    let mut cmd = Command::new(adb_path);
    cmd.args(["-s", loopback_addr, "shell", "input", "keyevent", &keycode.to_string()]);
    configure_portable_env(&mut cmd, adb_home, enable_adb_mdns);
    let out = cmd
        .output()
        .await
        .map_err(|e| format!("キー送信の実行に失敗しました: {e}"))?;
    let combined = format!(
        "{} {}",
        String::from_utf8_lossy(&out.stdout).trim(),
        String::from_utf8_lossy(&out.stderr).trim()
    )
    .trim()
    .to_string();

    if is_hyperos_inject_events_error(&combined) || combined.contains("SecurityException") {
        return Err(
            "HYPEROS_SECURITY_LOCK: POCO F7 の開発者向けオプション「USB デバッグ（セキュリティ設定）」が OFF のため、直接タッチ・キー入力がブロックされています。POCO F7 で「USB デバッグ（セキュリティ設定）」を ON にすると直接クリック操作が有効になります（または「仮想マウス操作 (UHID)」で操作してください）。"
                .to_string(),
        );
    }

    if !out.status.success() {
        return Err(format!("キー送信に失敗しました ({combined})"));
    }

    Ok(format!("キー入力 (keycode={keycode}) を送信しました"))
}

/// Checks if a scrcpy log line indicates Xiaomi HyperOS `INJECT_EVENTS` input blocking.
pub fn is_hyperos_inject_events_error(line: &str) -> bool {
    line.contains("INJECT_EVENTS")
        || line.contains("USB debugging (Security Settings)")
        || line.contains("Injecting input events requires")
}

/// Checks if a scrcpy log line indicates `/dev/uhid` virtual input permission or init failure.
pub fn is_uhid_input_error(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    lower.contains("/dev/uhid")
        || (lower.contains("uhid")
            && (lower.contains("error")
                || lower.contains("failed")
                || lower.contains("permission")
                || lower.contains("denied")))
}

/// Active child handle wrapper for `scrcpy v5.1`.
pub struct ManagedScrcpyProcess {
    pub child: Arc<Mutex<Option<Child>>>,
    pub status: Arc<Mutex<ScrcpySessionStatus>>,
}

impl Default for ManagedScrcpyProcess {
    fn default() -> Self {
        Self {
            child: Arc::new(Mutex::new(None)),
            status: Arc::new(Mutex::new(ScrcpySessionStatus::default())),
        }
    }
}

impl ManagedScrcpyProcess {
    /// Spawns `scrcpy` pointing at `serial`, streaming stdout/stderr into `on_log` and notifying `on_exit`.
    pub async fn spawn<F, E>(
        &self,
        scrcpy_path: &Path,
        adb_path: Option<&Path>,
        adb_home: &Path,
        serial: &str,
        settings: &AppSettings,
        on_log: F,
        on_exit: E,
    ) -> Result<ScrcpySessionStatus, String>
    where
        F: Fn(String, bool, bool) + Send + Sync + 'static,
        E: Fn(ScrcpySessionStatus) + Send + Sync + 'static,
    {
        self.stop().await;

        let args = build_scrcpy_args(serial, settings);
        let mut cmd = Command::new(scrcpy_path);
        cmd.args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(bin_dir) = scrcpy_path.parent() {
            cmd.current_dir(bin_dir);
        }
        configure_portable_env(&mut cmd, adb_home, settings.enable_adb_mdns);
        if let Some(adb) = adb_path {
            cmd.env("ADB", adb);
        }

        info!(?args, "Launching scrcpy v5.1");
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed spawning scrcpy: {e}"))?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        {
            let mut guard = self.child.lock().await;
            *guard = Some(child);
        }

        let new_status = ScrcpySessionStatus {
            running: true,
            serial: Some(serial.to_string()),
            input_mode: settings.input_mode,
            hyperos_inject_error_detected: false,
            uhid_error_detected: false,
            last_args: args,
        };
        {
            let mut s = self.status.lock().await;
            *s = new_status.clone();
        }

        let on_log = Arc::new(on_log);
        let on_exit = Arc::new(on_exit);
        let last_stderr = Arc::new(Mutex::new(Option::<String>::None));
        let status_for_err = self.status.clone();
        let on_log_err = on_log.clone();
        let last_stderr_err = last_stderr.clone();

        if let Some(out) = stdout {
            let on_log_out = on_log.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(out).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    on_log_out(format!("[scrcpy] {line}"), false, false);
                }
            });
        }

        if let Some(err) = stderr {
            tokio::spawn(async move {
                let mut reader = BufReader::new(err).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    let is_hyperos_err = is_hyperos_inject_events_error(&line);
                    let is_uhid_err = is_uhid_input_error(&line);
                    if is_hyperos_err || is_uhid_err {
                        if is_hyperos_err {
                            warn!(%line, "Detected HyperOS INJECT_EVENTS block");
                        }
                        if is_uhid_err {
                            warn!(%line, "Detected UHID virtual input failure");
                        }
                        let mut s = status_for_err.lock().await;
                        if is_hyperos_err {
                            s.hyperos_inject_error_detected = true;
                        }
                        if is_uhid_err {
                            s.uhid_error_detected = true;
                        }
                    }
                    {
                        let mut last = last_stderr_err.lock().await;
                        *last = Some(line.clone());
                    }
                    on_log_err(format!("[scrcpy:err] {line}"), is_hyperos_err, is_uhid_err);
                }
            });
        }

        // Wait briefly to catch immediate startup failures (e.g., invalid option or missing DLL)
        // and surface stderr directly to the desktop UI instead of pretending scrcpy is running.
        tokio::time::sleep(std::time::Duration::from_millis(450)).await;
        {
            let mut guard = self.child.lock().await;
            if let Some(proc) = guard.as_mut() {
                if let Ok(Some(exit)) = proc.try_wait() {
                    *guard = None;
                    let updated = {
                        let mut s = self.status.lock().await;
                        s.running = false;
                        s.clone()
                    };
                    on_exit(updated);
                    on_log(format!("[scrcpy] process exited with {exit}"), false, false);
                    let detail = last_stderr
                        .lock()
                        .await
                        .clone()
                        .unwrap_or_else(|| "詳細は下部の接続・プロセスログを確認してください".to_string());
                    return Err(format!("scrcpy v5.1 の起動に失敗しました ({exit}): {detail}"));
                }
            }
        }

        // Watch child process exit to keep UI status accurate.
        let child_arc = self.child.clone();
        let status_arc = self.status.clone();
        let on_log_exit = on_log;
        let on_exit_watch = on_exit;
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                let mut guard = child_arc.lock().await;
                let Some(proc) = guard.as_mut() else {
                    break;
                };
                match proc.try_wait() {
                    Ok(Some(exit)) => {
                        on_log_exit(format!("[scrcpy] process exited with {exit}"), false, false);
                        *guard = None;
                        let updated = {
                            let mut s = status_arc.lock().await;
                            s.running = false;
                            s.clone()
                        };
                        on_exit_watch(updated);
                        break;
                    }
                    Ok(None) => {}
                    Err(_) => {
                        *guard = None;
                        let updated = {
                            let mut s = status_arc.lock().await;
                            s.running = false;
                            s.clone()
                        };
                        on_exit_watch(updated);
                        break;
                    }
                }
            }
        });

        Ok(new_status)
    }

    /// Terminates any running `scrcpy` window process.
    pub async fn stop(&self) {
        let mut guard = self.child.lock().await;
        if let Some(mut proc) = guard.take() {
            let _ = proc.kill().await;
            let _ = proc.wait().await;
        }
        let mut s = self.status.lock().await;
        s.running = false;
    }

    pub async fn status(&self) -> ScrcpySessionStatus {
        self.status.lock().await.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrcpy_args_default_uses_zero_lag_h264_force_adb_forward_and_direct_sdk_touch() {
        let settings = AppSettings::default();
        let args = build_scrcpy_args("127.0.0.1:15555", &settings);

        assert!(args.contains(&"-s".to_string()));
        assert!(args.contains(&"127.0.0.1:15555".to_string()));
        assert!(args.contains(&"--force-adb-forward".to_string()));
        assert!(!args.contains(&"--tunnel-forward".to_string()));
        assert!(args.contains(&"--video-codec=h264".to_string()));
        assert!(args.contains(&"--max-size=960".to_string()));
        assert!(args.contains(&"--video-bit-rate=2M".to_string()));
        assert!(args.contains(&"--video-codec-options=i-frame-interval=2".to_string()));
        assert!(args.contains(&"--mouse=sdk".to_string()));
        assert!(args.contains(&"--keyboard=sdk".to_string()));
        assert!(args.contains(&"--no-mouse-hover".to_string()));
        assert!(args.contains(&"--no-audio".to_string()));
        assert!(!args.iter().any(|a| a.starts_with("--video-decoder=")));
        assert!(!args.iter().any(|a| a.starts_with("--hwdec=")));
    }

    #[test]
    fn scrcpy_args_android17_virtual_display_and_120hz_preset_and_uhid() {
        let mut settings = AppSettings::default();
        settings.video_preset = VideoPreset::PocoF7HighRefresh120;
        settings.virtual_display = true;
        settings.enable_audio = true;
        settings.turn_screen_off = true;
        settings.hardware_decoding = false;
        settings.input_mode = InputMode::Uhid;

        let args = build_scrcpy_args("127.0.0.1:15555", &settings);
        assert!(args.contains(&"--force-adb-forward".to_string()));
        assert!(args.contains(&"--video-codec=h265".to_string()));
        assert!(args.contains(&"--max-fps=120".to_string()));
        assert!(args.contains(&"--video-bit-rate=8M".to_string()));
        assert!(args.contains(&"--hwdec=disabled".to_string()));
        assert!(args.contains(&"--new-display=1920x1080/240".to_string()));
        assert!(args.contains(&"--vd-name=PocoRemote".to_string()));
        assert!(args.contains(&"--audio-codec=opus".to_string()));
        assert!(args.contains(&"--turn-screen-off".to_string()));
        assert!(args.contains(&"--mouse=uhid".to_string()));
        assert!(args.contains(&"--keyboard=uhid".to_string()));
        assert!(!args.contains(&"--no-mouse-hover".to_string()));
    }

    #[test]
    fn detects_hyperos_inject_events_and_uhid_errors() {
        assert!(is_hyperos_inject_events_error(
            "[server] ERROR: Injecting input events requires INJECT_EVENTS permission"
        ));
        assert!(is_hyperos_inject_events_error(
            "Make sure you have enabled \"USB debugging (Security Settings)\""
        ));
        assert!(!is_hyperos_inject_events_error("INFO: Texture: 1280x2800"));

        assert!(is_uhid_input_error(
            "[server] ERROR: Could not open /dev/uhid: EACCES (Permission denied)"
        ));
        assert!(!is_uhid_input_error("INFO: UHID keyboard created"));
    }

    #[test]
    fn parses_adb_devices_output_ignoring_daemon_messages() {
        let sample = "\
* daemon not running; starting now at tcp:5037
* daemon started successfully
List of devices attached
127.0.0.1:50081\toffline
abc123poco\tdevice
def456poco\tunauthorized
";
        let parsed = parse_adb_devices_output(sample);
        assert_eq!(
            parsed,
            vec![
                ("127.0.0.1:50081".to_string(), "offline".to_string()),
                ("abc123poco".to_string(), "device".to_string()),
                ("def456poco".to_string(), "unauthorized".to_string()),
            ]
        );
    }
}
