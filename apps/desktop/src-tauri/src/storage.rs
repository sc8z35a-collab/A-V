//! Portable user-space storage for PC Ed25519 identity, paired phones, settings, and isolated ADB keys.
//! Never writes to `Program Files` or `HKLM` registry keys so Windows 11 standard users need zero admin rights.

use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tunnel_core::{DeviceIdentity, TransportPolicy};

/// Video streaming quality preset tailored for POCO F7 (Snapdragon 8s Gen 4) over 4G/5G or Wi-Fi.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoPreset {
    /// 960px / 60fps / 2 Mbps H.264 — zero-bufferbloat ultra-low latency for responsive remote control.
    ZeroLag,
    /// 1280px / 60fps / 3 Mbps H.264 — low-latency HD on 4G/5G cellular or relay.
    MobileLowLatency,
    /// 1440px / 60fps / 4 Mbps H.264 — crisp balanced daily remote control.
    MobileBalanced,
    /// 1600px / 120fps / 8 Mbps HEVC — leverages POCO F7 120Hz OLED & direct P2P / strong 5G.
    PocoF7HighRefresh120,
    /// 1080px / 60fps / 2 Mbps AV1 — minimum cellular data consumption using Snapdragon 8s Gen 4 AV1 encoder.
    Av1DataSaver,
    /// User-customized codec / resolution / FPS / bitrate.
    Custom,
}

impl Default for VideoPreset {
    fn default() -> Self {
        Self::ZeroLag
    }
}

/// Hardware video codec supported by POCO F7 & scrcpy v5.1 GPU decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoCodec {
    H265,
    Av1,
    H264,
}

impl Default for VideoCodec {
    fn default() -> Self {
        Self::H264
    }
}

/// Input injection strategy for HyperOS 4 compatibility.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputMode {
    /// Linux kernel `/dev/uhid` virtual mouse + keyboard (`--mouse=uhid --keyboard=uhid`).
    /// Works on Xiaomi HyperOS 4 WITHOUT enabling "USB debugging (Security settings)" (captures cursor; LAlt releases).
    Uhid,
    /// Standard Android `INJECT_EVENTS` direct 1:1 absolute touch & keyboard (`--mouse=sdk --keyboard=sdk --no-mouse-hover`).
    /// Click/swipe directly on the phone screen. Requires "USB debugging (Security settings)" ON on HyperOS 4.
    SdkTouch,
}

impl Default for InputMode {
    fn default() -> Self {
        Self::SdkTouch
    }
}

/// Persisted settings for the desktop controller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppSettings {
    /// StrictRelayOnly (zero Windows Firewall UAC prompts) vs AutoP2p (direct P2P QUIC ultra-low latency).
    pub transport_policy: TransportPolicy,
    /// Optional custom self-hosted iroh relay URL.
    pub custom_relay_url: Option<String>,
    /// Selected video quality preset.
    pub video_preset: VideoPreset,
    /// Video codec (used directly in Custom mode and synced with presets).
    pub video_codec: VideoCodec,
    /// Maximum display dimension (`0` = native POCO F7 resolution).
    pub max_size: u16,
    /// Maximum framerate cap (e.g. 60, 90, 120).
    pub max_fps: u16,
    /// Video bitrate in Mbps.
    pub video_bit_rate_mbps: u16,
    /// Enable scrcpy v5.x Windows GPU hardware video decoding.
    pub hardware_decoding: bool,
    /// HyperOS 4 input mode (`sdk_touch` direct click or `uhid` virtual cursor).
    pub input_mode: InputMode,
    /// Automatically suggest / recover to UHID when HyperOS INJECT_EVENTS error is detected.
    pub auto_fallback_uhid: bool,
    /// Forward audio from POCO F7 to PC (Opus 64K).
    pub enable_audio: bool,
    /// Turn POCO F7 physical OLED screen off while controlling (`--turn-screen-off`).
    pub turn_screen_off: bool,
    /// Keep POCO F7 awake while connected (`--stay-awake`).
    pub stay_awake: bool,
    /// Launch Android 17 independent virtual desktop display (`--new-display --vd-name=PocoRemote`).
    pub virtual_display: bool,
    /// Enable ADB mDNS discovery (`ADB_MDNS=1`). Keep false (default) to prevent Windows Firewall UDP 5353 UAC popups.
    pub enable_adb_mdns: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            transport_policy: TransportPolicy::StrictRelayOnly,
            custom_relay_url: None,
            video_preset: VideoPreset::ZeroLag,
            video_codec: VideoCodec::H264,
            max_size: 960,
            max_fps: 60,
            video_bit_rate_mbps: 2,
            hardware_decoding: true,
            input_mode: InputMode::SdkTouch,
            auto_fallback_uhid: true,
            enable_audio: false,
            turn_screen_off: false,
            stay_awake: true,
            virtual_display: false,
            enable_adb_mdns: false,
        }
    }
}

/// A paired POCO F7 (or other Android 17) phone record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairedPhone {
    pub endpoint_id: String,
    pub device_name: String,
    pub relay_url: Option<String>,
    pub adb_port: u16,
    pub sas_code: String,
    pub paired_at_unix: u64,
}

/// Full persisted application configuration stored as JSON in user-space.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PersistedConfig {
    pub settings: AppSettings,
    pub paired_phones: Vec<PairedPhone>,
    pub selected_phone_id: Option<String>,
}

/// Manages portable directory layout and JSON/key persistence.
#[derive(Debug, Clone)]
pub struct PortableStorage {
    data_dir: PathBuf,
    adb_home_dir: PathBuf,
    is_portable_mode: bool,
}

impl PortableStorage {
    /// Resolves a writable user-space data directory:
    /// 1. If `<exe_dir>/.portable` or `<exe_dir>/portable_data` exists (portable ZIP mode) and is writable, uses `<exe_dir>/portable_data`.
    /// 2. Otherwise falls back to `%LOCALAPPDATA%\PocoRemote` (Windows) or XDG data dir (Linux/macOS).
    pub fn init() -> anyhow::Result<Self> {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()));

        let (data_dir, is_portable_mode) = if let Some(ref dir) = exe_dir {
            let marker = dir.join(".portable");
            let portable_dir = dir.join("portable_data");
            if marker.exists() || portable_dir.exists() {
                if fs::create_dir_all(&portable_dir).is_ok() {
                    (portable_dir, true)
                } else {
                    (default_user_data_dir(), false)
                }
            } else {
                (default_user_data_dir(), false)
            }
        } else {
            (default_user_data_dir(), false)
        };

        let adb_home_dir = data_dir.join("adb_home");
        fs::create_dir_all(&data_dir)?;
        fs::create_dir_all(&adb_home_dir)?;

        Ok(Self {
            data_dir,
            adb_home_dir,
            is_portable_mode,
        })
    }

    /// Creates storage rooted at an explicit path (used by unit tests).
    #[cfg(test)]
    pub fn with_dir(dir: PathBuf) -> anyhow::Result<Self> {
        let adb_home_dir = dir.join("adb_home");
        fs::create_dir_all(&dir)?;
        fs::create_dir_all(&adb_home_dir)?;
        Ok(Self {
            data_dir: dir,
            adb_home_dir,
            is_portable_mode: true,
        })
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn adb_home_dir(&self) -> &Path {
        &self.adb_home_dir
    }

    pub fn is_portable_mode(&self) -> bool {
        self.is_portable_mode
    }

    /// Loads or generates the Windows PC's persistent Ed25519 identity.
    pub fn load_or_create_identity(&self) -> anyhow::Result<DeviceIdentity> {
        let key_path = self.data_dir.join("pc_identity.key");
        if key_path.exists() {
            let content = fs::read_to_string(&key_path)?;
            if let Ok(id) = DeviceIdentity::from_hex(&content) {
                return Ok(id);
            }
        }
        let identity = DeviceIdentity::generate();
        fs::write(&key_path, identity.to_hex())?;
        Ok(identity)
    }

    /// Loads application settings and paired phones from `config.json`.
    pub fn load_config(&self) -> PersistedConfig {
        let path = self.data_dir.join("config.json");
        match fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str(&raw).unwrap_or_default(),
            Err(_) => PersistedConfig::default(),
        }
    }

    /// Saves application settings and paired phones atomically to `config.json`.
    pub fn save_config(&self, config: &PersistedConfig) -> anyhow::Result<()> {
        let path = self.data_dir.join("config.json");
        let tmp = self.data_dir.join("config.json.tmp");
        let serialized = serde_json::to_string_pretty(config)?;
        fs::write(&tmp, serialized)?;
        fs::rename(&tmp, &path)?;
        Ok(())
    }
}

fn default_user_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("PocoRemote")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portable_storage_roundtrip_identity_and_config() {
        let tmp = std::env::temp_dir().join(format!(
            "poco_remote_storage_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp);
        let storage = PortableStorage::with_dir(tmp.clone()).expect("init storage");

        let id1 = storage.load_or_create_identity().expect("create id");
        let id2 = storage.load_or_create_identity().expect("reload id");
        assert_eq!(id1.endpoint_id_string(), id2.endpoint_id_string());

        let mut cfg = storage.load_config();
        assert_eq!(cfg.settings.transport_policy, TransportPolicy::StrictRelayOnly);
        assert_eq!(cfg.settings.input_mode, InputMode::SdkTouch);
        assert_eq!(cfg.settings.video_preset, VideoPreset::ZeroLag);
        assert!(!cfg.settings.enable_adb_mdns);

        cfg.settings.max_fps = 120;
        storage.save_config(&cfg).expect("save config");
        let reloaded = storage.load_config();
        assert_eq!(reloaded.settings.max_fps, 120);

        let _ = fs::remove_dir_all(&tmp);
    }
}
