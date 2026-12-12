export type TransportPolicy = "strict_relay_only" | "auto_p2p";

export type VideoPreset =
  | "zero_lag"
  | "mobile_low_latency"
  | "mobile_balanced"
  | "poco_f7_high_refresh120"
  | "av1_data_saver"
  | "custom";

export type VideoCodec = "h265" | "av1" | "h264";

export type InputMode = "uhid" | "sdk_touch";

export interface AppSettings {
  transport_policy: TransportPolicy;
  custom_relay_url: string | null;
  video_preset: VideoPreset;
  video_codec: VideoCodec;
  max_size: number;
  max_fps: number;
  video_bit_rate_mbps: number;
  hardware_decoding: boolean;
  input_mode: InputMode;
  auto_fallback_uhid: boolean;
  enable_audio: boolean;
  turn_screen_off: boolean;
  stay_awake: boolean;
  virtual_display: boolean;
  enable_adb_mdns: boolean;
}

export interface PairedPhone {
  endpoint_id: string;
  device_name: string;
  relay_url: string | null;
  adb_port: number;
  sas_code: string;
  paired_at_unix: number;
}

export interface ConnectionPathInfo {
  mode: string;
  rtt_ms: number | null;
  detail: string;
}

export interface DeviceTelemetry {
  device_model: string;
  android_version: string;
  hyperos_version: string;
  network_type: string;
  battery_percent: number;
  is_charging: boolean;
  local_adb_ready: boolean;
  adb_port: number;
  recommend_uhid: boolean;
}

export interface PcTunnelStatus {
  state: string;
  local_proxy_addr: string | null;
  remote_phone_id: string;
  transport_policy: TransportPolicy;
  path: ConnectionPathInfo | null;
  app_rtt_ms: number | null;
  telemetry: DeviceTelemetry | null;
  last_message: string | null;
}

export interface ScrcpySessionStatus {
  running: boolean;
  serial: string | null;
  input_mode: InputMode;
  hyperos_inject_error_detected: boolean;
  uhid_error_detected: boolean;
  last_args: string[];
}

export interface AppStateSnapshot {
  pc_endpoint_id: string;
  settings: AppSettings;
  paired_phones: PairedPhone[];
  selected_phone_id: string | null;
  tunnel_status: PcTunnelStatus | null;
  scrcpy_status: ScrcpySessionStatus;
  logs: string[];
}

export interface PcPairingPayload {
  uri: string;
  pc_endpoint_id: string;
  device_name: string;
}

export interface EnvironmentDiagnostics {
  os_name: string;
  arch: string;
  is_portable_mode: boolean;
  data_dir: string;
  adb_home_dir: string;
  non_admin_manifest_enforced: boolean;
  scrcpy_found: boolean;
  scrcpy_path: string | null;
  scrcpy_version: string | null;
  adb_found: boolean;
  adb_path: string | null;
  adb_version: string | null;
  warnings: string[];
}
