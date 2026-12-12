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
    pub last_args: Vec<String>,
}

impl Default for ScrcpySessionStatus {
    fn default() -> Self {
        Self {
            running: false,
            serial: None,
            input_mode: InputMode::Uhid,
            hyperos_inject_error_detected: false,
            last_args: Vec::new(),
        }
    }
}

/// Builds deterministic, Windows 11 & HyperOS 4 optimized CLI arguments for `scrcpy v5.1`.
pub fn build_scrcpy_args(serial: &str, settings: &AppSettings) -> Vec<String> {
    let mut args = vec![
        "-s".to_string(),
        serial.to_string(),
        // CRITICAL for Windows non-admin / zero Firewall UAC: use forward tunnel (PC -> Phone over loopback).
        "--tunnel-forward".to_string(),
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

    // scrcpy v5.0/v5.1 enables GPU hardware decoding by default; allow explicit software fallback if disabled.
    if !settings.hardware_decoding {
        let sw_decoder = match codec {
            VideoCodec::H265 => "hevc",
            VideoCodec::Av1 => "libdav1d",
            VideoCodec::H264 => "h264",
        };
        args.push(format!("--video-decoder={sw_decoder}"));
    }

    // HyperOS 4 input handling: UHID bypasses Xiaomi's INJECT_EVENTS ("USB debugging (Security settings)") lock.
    match settings.input_mode {
        InputMode::Uhid => {
            args.push("--mouse=uhid".to_string());
            args.push("--keyboard=uhid".to_string());
        }
        InputMode::SdkTouch => {
            args.push("--mouse=sdk".to_string());
            args.push("--keyboard=sdk".to_string());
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
        VideoPreset::MobileLowLatency => (VideoCodec::H265, 1280, 60, 3),
        VideoPreset::MobileBalanced => (VideoCodec::H265, 1600, 60, 6),
        VideoPreset::PocoF7HighRefresh120 => (VideoCodec::H265, 1920, 120, 12),
        VideoPreset::Av1DataSaver => (VideoCodec::Av1, 1280, 60, 2),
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

/// Runs `adb connect <loopback_addr>` through the encrypted loopback tunnel.
pub async fn adb_connect_loopback(
    adb_path: &Path,
    adb_home: &Path,
    enable_adb_mdns: bool,
    loopback_addr: &str,
) -> Result<String, String> {
    let mut cmd = Command::new(adb_path);
    cmd.args(["connect", loopback_addr]);
    configure_portable_env(&mut cmd, adb_home, enable_adb_mdns);

    let output = cmd
        .output()
        .await
        .map_err(|e| format!("failed launching adb: {e}"))?;
    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
    .trim()
    .to_string();

    if !output.status.success() || combined.contains("cannot connect") || combined.contains("failed") {
        return Err(format!("adb connect failed: {combined}"));
    }
    Ok(combined)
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

/// Checks if a scrcpy log line indicates Xiaomi HyperOS `INJECT_EVENTS` input blocking.
pub fn is_hyperos_inject_events_error(line: &str) -> bool {
    line.contains("INJECT_EVENTS")
        || line.contains("USB debugging (Security Settings)")
        || line.contains("Injecting input events requires")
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
    /// Spawns `scrcpy` pointing at `serial`, streaming stdout/stderr into `on_log`.
    pub async fn spawn<F>(
        &self,
        scrcpy_path: &Path,
        adb_path: Option<&Path>,
        adb_home: &Path,
        serial: &str,
        settings: &AppSettings,
        on_log: F,
    ) -> Result<ScrcpySessionStatus, String>
    where
        F: Fn(String, bool) + Send + Sync + 'static,
    {
        self.stop().await;

        let args = build_scrcpy_args(serial, settings);
        let mut cmd = Command::new(scrcpy_path);
        cmd.args(&args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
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
            last_args: args,
        };
        {
            let mut s = self.status.lock().await;
            *s = new_status.clone();
        }

        let on_log = Arc::new(on_log);
        let status_for_err = self.status.clone();
        let on_log_err = on_log.clone();

        if let Some(out) = stdout {
            let on_log_out = on_log.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(out).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    on_log_out(format!("[scrcpy] {line}"), false);
                }
            });
        }

        if let Some(err) = stderr {
            tokio::spawn(async move {
                let mut reader = BufReader::new(err).lines();
                while let Ok(Some(line)) = reader.next_line().await {
                    let is_hyperos_err = is_hyperos_inject_events_error(&line);
                    if is_hyperos_err {
                        warn!(%line, "Detected HyperOS INJECT_EVENTS block");
                        let mut s = status_for_err.lock().await;
                        s.hyperos_inject_error_detected = true;
                    }
                    on_log_err(format!("[scrcpy:err] {line}"), is_hyperos_err);
                }
            });
        }

        // Watch child process exit to keep UI status accurate.
        let child_arc = self.child.clone();
        let status_arc = self.status.clone();
        let on_log_exit = on_log;
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                let mut guard = child_arc.lock().await;
                let Some(proc) = guard.as_mut() else {
                    break;
                };
                match proc.try_wait() {
                    Ok(Some(exit)) => {
                        on_log_exit(format!("[scrcpy] process exited with {exit}"), false);
                        *guard = None;
                        let mut s = status_arc.lock().await;
                        s.running = false;
                        break;
                    }
                    Ok(None) => {}
                    Err(_) => {
                        *guard = None;
                        let mut s = status_arc.lock().await;
                        s.running = false;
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
    fn scrcpy_args_default_uses_forward_tunnel_h265_and_uhid() {
        let settings = AppSettings::default();
        let args = build_scrcpy_args("127.0.0.1:15555", &settings);

        assert!(args.contains(&"-s".to_string()));
        assert!(args.contains(&"127.0.0.1:15555".to_string()));
        assert!(args.contains(&"--tunnel-forward".to_string()));
        assert!(args.contains(&"--video-codec=h265".to_string()));
        assert!(args.contains(&"--mouse=uhid".to_string()));
        assert!(args.contains(&"--keyboard=uhid".to_string()));
        assert!(args.contains(&"--no-audio".to_string()));
        assert!(!args.iter().any(|a| a.starts_with("--video-decoder=")));
    }

    #[test]
    fn scrcpy_args_android17_virtual_display_and_120hz_preset() {
        let mut settings = AppSettings::default();
        settings.video_preset = VideoPreset::PocoF7HighRefresh120;
        settings.virtual_display = true;
        settings.enable_audio = true;
        settings.turn_screen_off = true;
        settings.input_mode = InputMode::SdkTouch;

        let args = build_scrcpy_args("127.0.0.1:15555", &settings);
        assert!(args.contains(&"--max-fps=120".to_string()));
        assert!(args.contains(&"--video-bit-rate=12M".to_string()));
        assert!(args.contains(&"--new-display=1920x1080/240".to_string()));
        assert!(args.contains(&"--vd-name=PocoRemote".to_string()));
        assert!(args.contains(&"--audio-codec=opus".to_string()));
        assert!(args.contains(&"--turn-screen-off".to_string()));
        assert!(args.contains(&"--mouse=sdk".to_string()));
    }

    #[test]
    fn detects_hyperos_inject_events_error() {
        assert!(is_hyperos_inject_events_error(
            "[server] ERROR: Injecting input events requires INJECT_EVENTS permission"
        ));
        assert!(is_hyperos_inject_events_error(
            "Make sure you have enabled \"USB debugging (Security Settings)\""
        ));
        assert!(!is_hyperos_inject_events_error("INFO: Texture: 1280x2800"));
    }
}
