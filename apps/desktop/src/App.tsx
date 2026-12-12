import { useEffect, useId, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import QRCode from "qrcode";
import type {
  AppSettings,
  AppStateSnapshot,
  EnvironmentDiagnostics,
  InputMode,
  PcPairingPayload,
  PcTunnelStatus,
  ScrcpySessionStatus,
  VideoCodec,
  VideoPreset,
} from "./types";

const PRESETS: Array<{
  id: VideoPreset;
  label: string;
  desc: string;
  codec: VideoCodec;
  maxSize: number;
  fps: number;
  bitrate: number;
}> = [
  {
    id: "zero_lag",
    label: "⚡ ゼロ遅延・操作最優先",
    desc: "960px / 60fps / 2Mbps H.264（推奨）",
    codec: "h264",
    maxSize: 960,
    fps: 60,
    bitrate: 2,
  },
  {
    id: "mobile_low_latency",
    label: "4G/5G 低遅延 HD",
    desc: "1280px / 60fps / 3Mbps H.264",
    codec: "h264",
    maxSize: 1280,
    fps: 60,
    bitrate: 3,
  },
  {
    id: "mobile_balanced",
    label: "標準バランス",
    desc: "1440px / 60fps / 4Mbps H.264",
    codec: "h264",
    maxSize: 1440,
    fps: 60,
    bitrate: 4,
  },
  {
    id: "poco_f7_high_refresh120",
    label: "POCO F7 120Hz (直接P2P向け)",
    desc: "1600px / 120fps / 8Mbps HEVC",
    codec: "h265",
    maxSize: 1600,
    fps: 120,
    bitrate: 8,
  },
  {
    id: "av1_data_saver",
    label: "AV1 通信量節約",
    desc: "1080px / 60fps / 2Mbps AV1",
    codec: "av1",
    maxSize: 1080,
    fps: 60,
    bitrate: 2,
  },
];

function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** Light-dismiss fallback for engines that do not yet implement HTMLDialogElement.closedBy */
function attachClosedByFallback(dialog: HTMLDialogElement | null): () => void {
  if (!dialog || "closedBy" in HTMLDialogElement.prototype) {
    return () => {};
  }
  const outside = (e: PointerEvent) => {
    const r = dialog.getBoundingClientRect();
    return (
      e.clientX < r.left ||
      e.clientX > r.right ||
      e.clientY < r.top ||
      e.clientY > r.bottom
    );
  };
  let pressedOutside = false;
  const onDown = (e: PointerEvent) => {
    pressedOutside = outside(e);
  };
  const onUp = (e: PointerEvent) => {
    if (pressedOutside && outside(e)) {
      dialog.close();
    }
  };
  dialog.addEventListener("pointerdown", onDown);
  dialog.addEventListener("pointerup", onUp);
  return () => {
    dialog.removeEventListener("pointerdown", onDown);
    dialog.removeEventListener("pointerup", onUp);
  };
}

export function App() {
  const [appState, setAppState] = useState<AppStateSnapshot | null>(null);
  const [diag, setDiag] = useState<EnvironmentDiagnostics | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [errorBanner, setErrorBanner] = useState<string | null>(null);
  const [successBanner, setSuccessBanner] = useState<string | null>(null);
  const [hyperosWarning, setHyperosWarning] = useState<boolean>(false);
  const [uhidWarning, setUhidWarning] = useState<boolean>(false);

  // Native <dialog> modals
  const pairDialogRef = useRef<HTMLDialogElement>(null);
  const guideDialogRef = useRef<HTMLDialogElement>(null);
  const adbDialogRef = useRef<HTMLDialogElement>(null);
  const pairTitleId = useId();
  const guideTitleId = useId();
  const adbTitleId = useId();
  const [pcPairing, setPcPairing] = useState<PcPairingPayload | null>(null);
  const [qrDataUrl, setQrDataUrl] = useState<string>("");
  const [phoneTicketInput, setPhoneTicketInput] = useState<string>("");

  // PowerShell-free ADB 5555 setup modal state
  const [adbTab, setAdbTab] = useState<"usb" | "wifi">("usb");
  const [wifiPairAddr, setWifiPairAddr] = useState<string>("");
  const [wifiPairCode, setWifiPairCode] = useState<string>("");
  const [wifiConnectAddr, setWifiConnectAddr] = useState<string>("");
  const [adbDialogFeedback, setAdbDialogFeedback] = useState<{
    kind: "ok" | "error";
    text: string;
  } | null>(null);

  const refreshAll = async () => {
    if (!isTauriRuntime()) return;
    try {
      const [snapshot, envDiag] = await Promise.all([
        invoke<AppStateSnapshot>("get_app_state"),
        invoke<EnvironmentDiagnostics>("get_environment_diagnostics"),
      ]);
      setAppState(snapshot);
      setDiag(envDiag);
      if (snapshot.scrcpy_status.hyperos_inject_error_detected) {
        setHyperosWarning(true);
      }
      if (snapshot.scrcpy_status.uhid_error_detected) {
        setUhidWarning(true);
      }
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  useEffect(() => {
    void refreshAll();
    const cleanupPair = attachClosedByFallback(pairDialogRef.current);
    const cleanupGuide = attachClosedByFallback(guideDialogRef.current);
    const cleanupAdb = attachClosedByFallback(adbDialogRef.current);

    if (!isTauriRuntime()) {
      return () => {
        cleanupPair();
        cleanupGuide();
        cleanupAdb();
      };
    }

    const unlistenPromises = [
      listen<PcTunnelStatus | null>("tunnel-status", (event) => {
        setAppState((prev) =>
          prev ? { ...prev, tunnel_status: event.payload } : prev
        );
      }),
      listen<ScrcpySessionStatus>("scrcpy-status", (event) => {
        setAppState((prev) =>
          prev ? { ...prev, scrcpy_status: event.payload } : prev
        );
      }),
      listen<string>("scrcpy-log", (event) => {
        setAppState((prev) =>
          prev
            ? { ...prev, logs: [...prev.logs.slice(-199), event.payload] }
            : prev
        );
      }),
      listen<string>("hyperos-inject-error", () => {
        setHyperosWarning(true);
      }),
      listen<string>("uhid-input-error", () => {
        setUhidWarning(true);
      }),
    ];

    return () => {
      cleanupPair();
      cleanupGuide();
      cleanupAdb();
      for (const p of unlistenPromises) {
        void p.then((unlisten) => unlisten());
      }
    };
  }, []);

  const openPairDialog = async () => {
    setErrorBanner(null);
    if (isTauriRuntime()) {
      try {
        const payload = await invoke<PcPairingPayload>("create_pc_pairing_qr", {
          deviceName: "Windows 11 PC",
        });
        setPcPairing(payload);
        const url = await QRCode.toDataURL(payload.uri, {
          margin: 1,
          width: 240,
          errorCorrectionLevel: "M",
        });
        setQrDataUrl(url);
      } catch (err) {
        setErrorBanner(String(err));
      }
    }
    pairDialogRef.current?.showModal();
  };

  const handleImportPhoneTicket = async () => {
    if (!phoneTicketInput.trim()) return;
    setBusy("pairing");
    setErrorBanner(null);
    try {
      await invoke("import_phone_pairing_ticket", {
        ticketUri: phoneTicketInput.trim(),
      });
      setPhoneTicketInput("");
      await refreshAll();
      pairDialogRef.current?.close();
    } catch (err) {
      setErrorBanner(String(err));
    } finally {
      setBusy(null);
    }
  };

  const handleSelectPhone = async (endpointId: string) => {
    try {
      await invoke("select_paired_phone", { endpointId });
      await refreshAll();
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleRemovePhone = async (endpointId: string) => {
    try {
      await invoke("remove_paired_phone", { endpointId });
      await refreshAll();
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const saveSettings = async (next: AppSettings) => {
    setAppState((prev) => (prev ? { ...prev, settings: next } : prev));
    if (!isTauriRuntime()) return;
    try {
      await invoke("update_settings", { settings: next });
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const handleApplyPreset = (presetId: VideoPreset) => {
    if (!appState) return;
    const found = PRESETS.find((p) => p.id === presetId);
    const next: AppSettings = found
      ? {
          ...appState.settings,
          video_preset: presetId,
          video_codec: found.codec,
          max_size: found.maxSize,
          max_fps: found.fps,
          video_bit_rate_mbps: found.bitrate,
        }
      : { ...appState.settings, video_preset: "custom" };
    void saveSettings(next);
  };

  const handleConnectTunnel = async () => {
    setBusy("connecting");
    setErrorBanner(null);
    try {
      await invoke<PcTunnelStatus>("connect_tunnel", {
        phoneEndpointId: appState?.selected_phone_id ?? null,
      });
      await refreshAll();
    } catch (err) {
      setErrorBanner(String(err));
    } finally {
      setBusy(null);
    }
  };

  const handleDisconnectTunnel = async () => {
    setBusy("disconnecting");
    setErrorBanner(null);
    try {
      await invoke("disconnect_tunnel");
      setHyperosWarning(false);
      await refreshAll();
    } catch (err) {
      setErrorBanner(String(err));
    } finally {
      setBusy(null);
    }
  };

  const handleLaunchScrcpy = async (forceUhid = false) => {
    setBusy("scrcpy");
    setErrorBanner(null);
    setHyperosWarning(false);
    setUhidWarning(false);
    try {
      if (forceUhid && appState) {
        await saveSettings({ ...appState.settings, input_mode: "uhid" });
      }
      await invoke<ScrcpySessionStatus>("launch_scrcpy", { forceUhid });
      await refreshAll();
    } catch (err) {
      setErrorBanner(String(err));
    } finally {
      setBusy(null);
    }
  };

  const handleSwitchInputMode = async (mode: InputMode) => {
    if (!appState) return;
    setBusy("scrcpy");
    setErrorBanner(null);
    setHyperosWarning(false);
    setUhidWarning(false);
    try {
      await saveSettings({ ...appState.settings, input_mode: mode });
      if (appState.tunnel_status?.state === "connected") {
        await invoke<ScrcpySessionStatus>("launch_scrcpy", {
          forceUhid: mode === "uhid",
        });
      }
      await refreshAll();
    } catch (err) {
      setErrorBanner(String(err));
    } finally {
      setBusy(null);
    }
  };

  const handleApplyUltraLowLatency = async () => {
    if (!appState) return;
    setBusy("connecting");
    setErrorBanner(null);
    setSuccessBanner(null);
    try {
      const next: AppSettings = {
        ...appState.settings,
        transport_policy: "auto_p2p",
        video_preset: "zero_lag",
        video_codec: "h264",
        max_size: 960,
        max_fps: 60,
        video_bit_rate_mbps: 2,
        enable_audio: false,
      };
      await saveSettings(next);
      const wasConnected = appState.tunnel_status?.state === "connected";
      const wasScrcpy = appState.scrcpy_status.running;
      if (wasConnected) {
        await invoke("disconnect_tunnel");
        await invoke<PcTunnelStatus>("connect_tunnel", {
          phoneEndpointId: appState.selected_phone_id ?? null,
        });
        if (wasScrcpy) {
          await invoke<ScrcpySessionStatus>("launch_scrcpy", {
            forceUhid: next.input_mode === "uhid",
          });
        }
      }
      setSuccessBanner(
        "超低遅延モード（直接 P2P QUIC + H.264 / 960px / 2Mbps）を適用しました！"
      );
      await refreshAll();
    } catch (err) {
      setErrorBanner(String(err));
    } finally {
      setBusy(null);
    }
  };

  const handleSendKey = async (keycode: number) => {
    setErrorBanner(null);
    try {
      await invoke<string>("send_remote_key", { keycode });
    } catch (err) {
      const msg = String(err);
      if (msg.includes("HYPEROS_SECURITY_LOCK")) {
        setHyperosWarning(true);
      }
      setErrorBanner(msg);
    }
  };

  const handleStopScrcpy = async () => {
    try {
      await invoke("stop_scrcpy");
      await refreshAll();
    } catch (err) {
      setErrorBanner(String(err));
    }
  };

  const openAdbDialog = () => {
    setAdbDialogFeedback(null);
    adbDialogRef.current?.showModal();
  };

  const handleEnableAdbUsb = async () => {
    setBusy("adb-usb");
    setAdbDialogFeedback(null);
    try {
      const msg = await invoke<string>("enable_phone_adb_usb", { port: 5555 });
      setAdbDialogFeedback({ kind: "ok", text: msg });
      setSuccessBanner(msg);
      setErrorBanner(null);
      await refreshAll();
    } catch (err) {
      setAdbDialogFeedback({ kind: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  };

  const handleEnableAdbWifi = async () => {
    setBusy("adb-wifi");
    setAdbDialogFeedback(null);
    try {
      const msg = await invoke<string>("enable_phone_adb_wifi", {
        pairAddr: wifiPairAddr.trim() || null,
        pairCode: wifiPairCode.trim() || null,
        connectAddr: wifiConnectAddr.trim(),
        port: 5555,
      });
      setAdbDialogFeedback({ kind: "ok", text: msg });
      setSuccessBanner(msg);
      setErrorBanner(null);
      setWifiPairCode("");
      await refreshAll();
    } catch (err) {
      setAdbDialogFeedback({ kind: "error", text: String(err) });
    } finally {
      setBusy(null);
    }
  };

  const settings = appState?.settings;
  const tunnel = appState?.tunnel_status;
  const isTunnelConnected = tunnel?.state === "connected";
  const scrcpyRunning = appState?.scrcpy_status.running ?? false;
  const telemetry = tunnel?.telemetry;
  const isLocalAdbError =
    Boolean(errorBanner?.includes("LOCAL_ADB_STOPPED")) ||
    Boolean(errorBanner?.includes("ADB接続に失敗"));
  const isAdbUnauthorized = Boolean(errorBanner?.includes("ADB_UNAUTHORIZED"));
  const isHyperOsLockError = Boolean(
    errorBanner?.includes("HYPEROS_SECURITY_LOCK")
  );

  return (
    <div className="app-shell">
      <header className="top-bar">
        <div className="brand-lockup">
          <div className="brand-badge" aria-hidden="true">
            F7
          </div>
          <div>
            <h1 className="brand-title">POCO Remote v0.1.4</h1>
            <p className="brand-sub">
              Windows 11 非管理者ポータブル × POCO F7 (HyperOS 4 / Android 17)
            </p>
          </div>
        </div>

        <div className="status-pills">
          <span className="pill pill--ok">UAC ゼロ / 標準ユーザー動作</span>
          {settings?.transport_policy === "strict_relay_only" ? (
            <span className="pill">TLS 443 リレー専用</span>
          ) : (
            <span className="pill pill--ok">超低遅延 Auto P2P QUIC</span>
          )}
          <span
            className={`pill ${isTunnelConnected ? "pill--ok" : "pill--warn"}`}
          >
            {isTunnelConnected ? "E2EE トンネル接続中" : "未接続"}
          </span>
          <button
            type="button"
            className="btn btn-primary"
            onClick={openAdbDialog}
          >
            ADB 5555 有効化 (PS不要)
          </button>
          <button
            type="button"
            className="btn"
            onClick={() => guideDialogRef.current?.showModal()}
          >
            HyperOS 4 ガイド
          </button>
        </div>
      </header>

      {successBanner && (
        <div className="alert alert--ok" role="status">
          <strong>完了:</strong> {successBanner}
        </div>
      )}

      {errorBanner && (
        <div
          className={`alert ${
            isAdbUnauthorized || isHyperOsLockError
              ? "alert--warn"
              : "alert--danger"
          }`}
          role="alert"
        >
          <strong>
            {isAdbUnauthorized
              ? "端末側の許可が必要です:"
              : isHyperOsLockError
                ? "HyperOS 4 の入力設定を確認してください:"
                : "エラー:"}
          </strong>{" "}
          {errorBanner.replace(
            /^(LOCAL_ADB_STOPPED|ADB_UNAUTHORIZED|HYPEROS_SECURITY_LOCK):\s*/,
            ""
          )}
          {isLocalAdbError && (
            <div className="btn-row" style={{ marginTop: 8 }}>
              <button
                type="button"
                className="btn btn-primary"
                onClick={openAdbDialog}
              >
                今すぐ ADB 5555 を有効化（PowerShell 不要）
              </button>
            </div>
          )}
          {isAdbUnauthorized && (
            <div className="btn-row" style={{ marginTop: 8 }}>
              <button
                type="button"
                className="btn btn-primary"
                disabled={busy !== null}
                onClick={() => void handleLaunchScrcpy(false)}
              >
                POCO F7 で「許可」したので今すぐ再接続
              </button>
            </div>
          )}
        </div>
      )}

      {hyperosWarning && (
        <div className="alert alert--warn" role="alert">
          <strong>
            HyperOS 4 の入力制限 (INJECT_EVENTS) を検知しました。
          </strong>{" "}
          PC から指と同じように直接クリック操作するには、POCO F7 の{" "}
          <strong>
            設定 → 追加設定 → 開発者向けオプション →「USB デバッグ（セキュリティ設定）」を ON
          </strong>{" "}
          にしてください。設定できない場合は下のボタンで UHID 仮想マウスへ切り替えられます（画面内クリックでスマホに矢印カーソル表示／
          <code>左 Alt</code> で解除）。
          <div className="btn-row" style={{ marginTop: 8 }}>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void handleSwitchInputMode("uhid")}
            >
              仮想マウス (UHID) で再起動
            </button>
            <button
              type="button"
              className="btn"
              onClick={() => void handleSwitchInputMode("sdk_touch")}
            >
              セキュリティ設定を ON にしたので直接タッチで再起動
            </button>
          </div>
        </div>
      )}

      {uhidWarning && (
        <div className="alert alert--warn" role="alert">
          <strong>仮想マウス (UHID) が端末側で拒否されました。</strong>{" "}
          POCO F7 の開発者向けオプションで{" "}
          <strong>「USB デバッグ（セキュリティ設定）」を ON</strong>{" "}
          にして、「直接タッチ操作 (SDK)」へ切り替えてください。
          <div className="btn-row" style={{ marginTop: 8 }}>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void handleSwitchInputMode("sdk_touch")}
            >
              直接タッチ操作 (SDK) に切り替えて再起動
            </button>
          </div>
        </div>
      )}

      {diag && diag.warnings.length > 0 && (
        <div className="alert alert--warn">
          {diag.warnings.map((w, i) => (
            <div key={i}>{w}</div>
          ))}
        </div>
      )}

      <main className="main-grid">
        {/* Left Column: Device Management, Tunnel & Launch */}
        <section className="card" aria-label="端末接続とリモート操作">
          <div className="card-header">
            <h2 className="card-title">1. ペアリング済み POCO F7</h2>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => void openPairDialog()}
            >
              ＋ 端末ペアリング (QR)
            </button>
          </div>

          <div className="device-list">
            {!appState || appState.paired_phones.length === 0 ? (
              <div className="alert">
                まだ POCO F7 が登録されていません。「＋ 端末ペアリング (QR)」から
                POCO F7 のコンパニオンアプリと相互認証（Ed25519）を行ってください。
              </div>
            ) : (
              appState.paired_phones.map((phone) => {
                const selected = appState.selected_phone_id === phone.endpoint_id;
                return (
                  <div
                    key={phone.endpoint_id}
                    className={`device-item ${selected ? "device-item--selected" : ""}`}
                  >
                    <div>
                      <strong>{phone.device_name}</strong>
                      <div className="muted mono">
                        ID: {phone.endpoint_id.slice(0, 16)}… / 確認コード:{" "}
                        <strong>{phone.sas_code}</strong>
                      </div>
                    </div>
                    <div className="btn-row">
                      {!selected && (
                        <button
                          type="button"
                          className="btn"
                          onClick={() => void handleSelectPhone(phone.endpoint_id)}
                        >
                          選択
                        </button>
                      )}
                      <button
                        type="button"
                        className="btn btn-danger"
                        onClick={() => void handleRemovePhone(phone.endpoint_id)}
                      >
                        解除
                      </button>
                    </div>
                  </div>
                );
              })
            )}
          </div>

          <div className="card-header">
            <h2 className="card-title">2. リモート接続（PC Wi-Fi ↔ スマホ 4G/5G）</h2>
            <button
              type="button"
              className="btn btn-sm"
              disabled={busy !== null || !settings}
              onClick={() => void handleApplyUltraLowLatency()}
              title="直接 P2P QUIC + H.264 / 960px / 2Mbps へワンクリック最適化"
            >
              ⚡ 超低遅延を自動設定
            </button>
          </div>

          <div className="btn-row">
            {!isTunnelConnected ? (
              <button
                type="button"
                className="btn btn-primary btn-block"
                disabled={
                  busy !== null ||
                  !appState ||
                  appState.paired_phones.length === 0
                }
                onClick={() => void handleConnectTunnel()}
              >
                {busy === "connecting"
                  ? "E2EE トンネル接続中..."
                  : "E2EE 暗号化トンネルを接続"}
              </button>
            ) : (
              <>
                <button
                  type="button"
                  className="btn btn-primary"
                  style={{ flex: 1 }}
                  disabled={busy !== null}
                  onClick={() => void handleLaunchScrcpy(false)}
                >
                  {scrcpyRunning
                    ? "リモート画面を再起動 (scrcpy v5.1)"
                    : "リモート画面を起動 (scrcpy v5.1 GPU)"}
                </button>
                {scrcpyRunning && (
                  <button
                    type="button"
                    className="btn"
                    onClick={() => void handleStopScrcpy()}
                  >
                    画面停止
                  </button>
                )}
                <button
                  type="button"
                  className="btn btn-danger"
                  disabled={busy !== null}
                  onClick={() => void handleDisconnectTunnel()}
                >
                  切断
                </button>
              </>
            )}
          </div>

          {/* 1-Click PC Control Mode & Quick Remote Keys */}
          {settings && (
            <div className="alert">
              <div
                style={{
                  display: "flex",
                  justifyContent: "space-between",
                  alignItems: "center",
                  gap: 8,
                  flexWrap: "wrap",
                  marginBottom: 8,
                }}
              >
                <strong>PC からの操作方式:</strong>
                <div className="btn-row">
                  <button
                    type="button"
                    className={`btn btn-sm ${
                      settings.input_mode === "sdk_touch" ? "btn-primary" : ""
                    }`}
                    disabled={busy !== null}
                    onClick={() => void handleSwitchInputMode("sdk_touch")}
                  >
                    👆 直接タッチ操作 (推奨)
                  </button>
                  <button
                    type="button"
                    className={`btn btn-sm ${
                      settings.input_mode === "uhid" ? "btn-primary" : ""
                    }`}
                    disabled={busy !== null}
                    onClick={() => void handleSwitchInputMode("uhid")}
                  >
                    🖱️ 仮想マウス (UHID)
                  </button>
                </div>
              </div>
              <div className="muted">
                {settings.input_mode === "sdk_touch" ? (
                  <>
                    画面上をクリック・ドラッグするだけで指と同じように直接操作できます（右クリック=戻る／中クリック=ホーム）。反応しない場合は POCO F7 の開発者オプションで{" "}
                    <strong>「USB デバッグ（セキュリティ設定）」を ON</strong> にしてください。
                  </>
                ) : (
                  <>
                    セキュリティ設定不要。リモート画面内を <strong>1 回クリック</strong> するとスマホ画面上に矢印カーソルが出て操作できます（<strong>左 Alt</strong> で PC カーソル復帰）。
                  </>
                )}
              </div>

              {isTunnelConnected && (
                <div className="quick-bar" style={{ marginTop: 10 }}>
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => void handleSendKey(3)}
                  >
                    🏠 ホーム
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => void handleSendKey(4)}
                  >
                    ◀ 戻る
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => void handleSendKey(187)}
                  >
                    ▢ 履歴
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => void handleSendKey(26)}
                  >
                    ⏻ 電源/画面ON
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => void handleSendKey(24)}
                  >
                    🔊 音量＋
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm"
                    onClick={() => void handleSendKey(25)}
                  >
                    🔉 音量－
                  </button>
                </div>
              )}
            </div>
          )}

          {/* Live Telemetry Panel */}
          <div className="telemetry-grid">
            <div className="metric-box">
              <span className="metric-label">通信経路 / RTT</span>
              <span className="metric-value">
                {tunnel?.path
                  ? `${tunnel.path.mode === "direct_p2p" ? "直接 P2P" : "TLS 443 リレー"} / ${tunnel.app_rtt_ms ?? tunnel.path.rtt_ms ?? "--"} ms`
                  : "待機中"}
              </span>
            </div>
            <div className="metric-box">
              <span className="metric-label">ループバック ADB プロキシ</span>
              <span className="metric-value mono">
                {tunnel?.local_proxy_addr ?? "127.0.0.1 (未起動)"}
              </span>
            </div>
            <div className="metric-box">
              <span className="metric-label">POCO F7 回線 / バッテリー</span>
              <span className="metric-value">
                {telemetry
                  ? `${telemetry.network_type} / ${telemetry.battery_percent >= 0 ? `${telemetry.battery_percent}%` : "--"}${telemetry.is_charging ? " ⚡" : ""}`
                  : "--"}
              </span>
            </div>
            <div className="metric-box">
              <span className="metric-label">端末側 ADB (127.0.0.1:5555)</span>
              <span className="metric-value">
                {telemetry
                  ? telemetry.local_adb_ready
                    ? "稼働中 (操作可能)"
                    : "停止中 (再起動後は再有効化が必要)"
                  : "--"}
              </span>
            </div>
          </div>

          {/* Environment Diagnostics */}
          {diag && (
            <div className="alert">
              <div>
                <strong>ポータブル環境診断:</strong>{" "}
                {diag.is_portable_mode ? "ポータブル ZIP モード" : "ユーザー領域モード"} /{" "}
                scrcpy: {diag.scrcpy_version ?? "未配置"} / adb:{" "}
                {diag.adb_version ?? "未配置"}
              </div>
              <div className="muted mono" style={{ marginTop: 4 }}>
                データ領域: {diag.data_dir}
              </div>
            </div>
          )}
        </section>

        {/* Right Column: Quality, HyperOS 4 Input, Firewall Policy */}
        <section className="card" aria-label="映像・入力・セキュリティ設定">
          <div className="card-header">
            <h2 className="card-title">3. 画質・モバイル回線最適化プリセット</h2>
          </div>

          {settings && (
            <>
              <div className="preset-grid">
                {PRESETS.map((preset) => (
                  <button
                    key={preset.id}
                    type="button"
                    className={`preset-card ${
                      settings.video_preset === preset.id
                        ? "preset-card--active"
                        : ""
                    }`}
                    onClick={() => handleApplyPreset(preset.id)}
                  >
                    <span className="preset-name">{preset.label}</span>
                    <span className="preset-desc">{preset.desc}</span>
                  </button>
                ))}
              </div>

              <div className="form-grid">
                <label className="field">
                  <span>動画コーデック</span>
                  <select
                    value={settings.video_codec}
                    onChange={(e) =>
                      void saveSettings({
                        ...settings,
                        video_preset: "custom",
                        video_codec: e.target.value as VideoCodec,
                      })
                    }
                  >
                    <option value="h265">H.265 / HEVC (推奨・高効率)</option>
                    <option value="av1">AV1 (Snapdragon 8s Gen 4 省帯域)</option>
                    <option value="h264">H.264 (互換性重視)</option>
                  </select>
                </label>

                <label className="field">
                  <span>最大 FPS (POCO F7 最大 120Hz)</span>
                  <select
                    value={settings.max_fps}
                    onChange={(e) =>
                      void saveSettings({
                        ...settings,
                        video_preset: "custom",
                        max_fps: Number(e.target.value),
                      })
                    }
                  >
                    <option value={30}>30 fps</option>
                    <option value={60}>60 fps (推奨)</option>
                    <option value={90}>90 fps</option>
                    <option value={120}>120 fps (滑らか)</option>
                  </select>
                </label>

                <label className="field">
                  <span>解像度上限 (px)</span>
                  <select
                    value={settings.max_size}
                    onChange={(e) =>
                      void saveSettings({
                        ...settings,
                        video_preset: "custom",
                        max_size: Number(e.target.value),
                      })
                    }
                  >
                    <option value={720}>720px (最軽量)</option>
                    <option value={960}>960px (ゼロ遅延推奨)</option>
                    <option value={1080}>1080px (4G 低帯域)</option>
                    <option value={1280}>1280px (低遅延 HD)</option>
                    <option value={1440}>1440px (標準バランス)</option>
                    <option value={1600}>1600px (高精細)</option>
                    <option value={1920}>1920px (フルHD)</option>
                    <option value={0}>ネイティブ解像度</option>
                  </select>
                </label>

                <label className="field">
                  <span>映像ビットレート ({settings.video_bit_rate_mbps} Mbps)</span>
                  <input
                    type="range"
                    min={1}
                    max={20}
                    value={settings.video_bit_rate_mbps}
                    onChange={(e) =>
                      void saveSettings({
                        ...settings,
                        video_preset: "custom",
                        video_bit_rate_mbps: Number(e.target.value),
                      })
                    }
                  />
                </label>
              </div>

              <div className="card-header">
                <h2 className="card-title">4. HyperOS 4 入力 & 通信経路（遅延対策）</h2>
              </div>

              <div className="form-grid">
                <label className="field">
                  <span>HyperOS 4 入力方式</span>
                  <select
                    value={settings.input_mode}
                    onChange={(e) =>
                      void saveSettings({
                        ...settings,
                        input_mode: e.target.value as InputMode,
                      })
                    }
                  >
                    <option value="sdk_touch">
                      直接タッチ操作 (SDK — 画面クリックで即操作・推奨)
                    </option>
                    <option value="uhid">
                      仮想マウス (UHID — セキュリティ設定不要・左Altで解除)
                    </option>
                  </select>
                </label>

                <label className="field">
                  <span>通信経路モード（切断→再接続で反映）</span>
                  <select
                    value={settings.transport_policy}
                    onChange={(e) =>
                      void saveSettings({
                        ...settings,
                        transport_policy: e.target
                          .value as AppSettings["transport_policy"],
                      })
                    }
                  >
                    <option value="auto_p2p">
                      Auto P2P QUIC (直接接続で超低遅延・自動リレー併用)
                    </option>
                    <option value="strict_relay_only">
                      Strict Relay-Only (TLS 443 専用・Firewall 警告ゼロ)
                    </option>
                  </select>
                </label>
              </div>

              <div className="toggle-list">
                <label className="toggle-row">
                  <input
                    type="checkbox"
                    checked={settings.hardware_decoding}
                    onChange={(e) =>
                      void saveSettings({
                        ...settings,
                        hardware_decoding: e.target.checked,
                      })
                    }
                  />
                  <span>
                    Windows GPU ハードウェアデコードを有効化（scrcpy v5.1 標準・超低負荷）
                  </span>
                </label>

                <label className="toggle-row">
                  <input
                    type="checkbox"
                    checked={settings.virtual_display}
                    onChange={(e) =>
                      void saveSettings({
                        ...settings,
                        virtual_display: e.target.checked,
                      })
                    }
                  />
                  <span>
                    Android 17 仮想ディスプレイモード（--new-display 1920×1080 / 独立ウィンドウ）
                  </span>
                </label>

                <label className="toggle-row">
                  <input
                    type="checkbox"
                    checked={settings.turn_screen_off}
                    onChange={(e) =>
                      void saveSettings({
                        ...settings,
                        turn_screen_off: e.target.checked,
                      })
                    }
                  />
                  <span>操作中は POCO F7 の物理 OLED 画面をオフにして省電力・発熱抑止</span>
                </label>

                <label className="toggle-row">
                  <input
                    type="checkbox"
                    checked={settings.enable_audio}
                    onChange={(e) =>
                      void saveSettings({
                        ...settings,
                        enable_audio: e.target.checked,
                      })
                    }
                  />
                  <span>POCO F7 の音声を PC へ転送（Opus 64K / 通信量微増）</span>
                </label>

                <label className="toggle-row">
                  <input
                    type="checkbox"
                    checked={settings.enable_adb_mdns}
                    onChange={(e) =>
                      void saveSettings({
                        ...settings,
                        enable_adb_mdns: e.target.checked,
                      })
                    }
                  />
                  <span>
                    同一 LAN 用 ADB Wi-Fi 2.0 (mDNS) を有効化（※オフのままにすると UDP 5353 警告を完全回避）
                  </span>
                </label>
              </div>
            </>
          )}
        </section>
      </main>

      {/* Live Diagnostics Log */}
      <section className="card" aria-label="接続ログ">
        <div className="card-header">
          <h2 className="card-title">接続・プロセスログ</h2>
          <button
            type="button"
            className="btn"
            onClick={() => void refreshAll()}
          >
            診断を更新
          </button>
        </div>
        <div className="log-box mono scroller" aria-live="polite">
          {appState?.logs.length
            ? appState.logs.join("\n")
            : "[ui] プレビューモード（Tauri ランタイム外）"}
        </div>
      </section>

      {/* Native Modal Dialog: QR Pairing */}
      <dialog
        ref={pairDialogRef}
        aria-labelledby={pairTitleId}
        {...({ closedby: "any" } as Record<string, string>)}
      >
        <div className="dialog-body">
          <h1 id={pairTitleId}>POCO F7 とのゼロトラスト相互ペアリング</h1>
          <p className="muted" style={{ margin: 0 }}>
            Step 1: POCO F7 のコンパニオンアプリでこの QR コードを読み取り、この
            Windows 11 PC を許可リストに追加してください。
          </p>

          {qrDataUrl && (
            <div className="qr-frame">
              <img src={qrDataUrl} alt="Windows 11 PC ペアリング用 QR コード" />
            </div>
          )}

          {pcPairing && (
            <div className="field">
              <span className="muted">PC ペアリング URI（手動コピー用）</span>
              <input
                type="text"
                readOnly
                className="mono"
                value={pcPairing.uri}
                onFocus={(e) => e.currentTarget.select()}
              />
            </div>
          )}

          <label className="field">
            <span>
              Step 2: POCO F7 アプリに表示された端末チケット（
              <code className="mono">pocoremote://pair/v1/...</code>）を貼り付け
            </span>
            <textarea
              rows={3}
              className="mono"
              placeholder="pocoremote://pair/v1/..."
              value={phoneTicketInput}
              onChange={(e) => setPhoneTicketInput(e.target.value)}
            />
          </label>

          <form method="dialog" className="btn-row" style={{ justifyContent: "flex-end" }}>
            <button type="submit" value="cancel" className="btn">
              閉じる
            </button>
            <button
              type="button"
              className="btn btn-primary"
              disabled={busy === "pairing" || !phoneTicketInput.trim()}
              onClick={() => void handleImportPhoneTicket()}
            >
              {busy === "pairing" ? "登録中..." : "POCO F7 を登録"}
            </button>
          </form>
        </div>
      </dialog>

      {/* Native Modal Dialog: PowerShell-Free ADB 5555 Activator */}
      <dialog
        ref={adbDialogRef}
        aria-labelledby={adbTitleId}
        {...({ closedby: "any" } as Record<string, string>)}
      >
        <div className="dialog-body">
          <h1 id={adbTitleId}>ローカル ADB (5555) 有効化 — PowerShell / コマンド不要</h1>
          <p className="muted" style={{ margin: 0 }}>
            このアプリが内蔵の <code>adb.exe</code> を直接実行するため、PowerShell や
            コマンドプロンプトが使えない制限付き Windows 11 環境でも有効化できます。一度有効化すれば、次回スマホ再起動まで
            USB・Wi-Fi なしの 4G/5G 単体で操作できます。
          </p>

          <div className="btn-row">
            <button
              type="button"
              className={`btn ${adbTab === "usb" ? "btn-primary" : ""}`}
              style={{ flex: 1 }}
              onClick={() => {
                setAdbTab("usb");
                setAdbDialogFeedback(null);
              }}
            >
              方法 A: USB ケーブル (最速・1クリック)
            </button>
            <button
              type="button"
              className={`btn ${adbTab === "wifi" ? "btn-primary" : ""}`}
              style={{ flex: 1 }}
              onClick={() => {
                setAdbTab("wifi");
                setAdbDialogFeedback(null);
              }}
            >
              方法 B: ケーブルなし (一時 Wi-Fi)
            </button>
          </div>

          {adbTab === "usb" ? (
            <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              <ol style={{ margin: 0, paddingLeft: 20, fontSize: "0.84rem" }}>
                <li>
                  POCO F7 で <strong>設定 → デバイス情報 → OS バージョンを 7 回タップ</strong>
                </li>
                <li>
                  <strong>設定 → 追加設定 → 開発者向けオプション → USB デバッグ</strong> を ON
                </li>
                <li>
                  USB ケーブルで PC と繋ぎ、スマホ画面の「USB デバッグを許可」をタップ
                </li>
                <li>下のボタンを 1 回クリック（完了後すぐ USB を抜けます）</li>
              </ol>
              <button
                type="button"
                className="btn btn-primary btn-block"
                disabled={busy !== null}
                onClick={() => void handleEnableAdbUsb()}
              >
                {busy === "adb-usb"
                  ? "USB 端末を検出して有効化中..."
                  : "USB 接続の POCO F7 で ADB (5555) を有効化"}
              </button>
            </div>
          ) : (
            <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              <ol style={{ margin: 0, paddingLeft: 20, fontSize: "0.84rem" }}>
                <li>
                  <strong>重要:</strong> 開発者向けオプションの{" "}
                  <strong>「USB デバッグ」も必ず ON のまま</strong>{" "}
                  にしてください（OFF のままだと Wi-Fi を切った瞬間にポート 5555 が停止します）。
                </li>
                <li>
                  PC と同じ Wi-Fi に一時接続し、POCO F7 の{" "}
                  <strong>開発者向けオプション → ワイヤレスデバッグ</strong> を ON にして開く
                </li>
                <li>
                  初回のみ「ペア設定コードによるデバイスのペア設定」の IP:ポート と 6 桁コードを入力
                </li>
                <li>
                  ワイヤレスデバッグ画面のメイン「IP アドレスとポート」を入力して実行（完了後は Wi-Fi を切って 4G/5G で利用可）
                </li>
              </ol>

              <div className="form-grid">
                <label className="field">
                  <span>ペアリング用 IP:ポート (初回のみ)</span>
                  <input
                    type="text"
                    className="mono"
                    placeholder="192.168.1.25:41234"
                    value={wifiPairAddr}
                    onChange={(e) => setWifiPairAddr(e.target.value)}
                  />
                </label>
                <label className="field">
                  <span>6 桁ペアリングコード (初回のみ)</span>
                  <input
                    type="text"
                    className="mono"
                    placeholder="123456"
                    value={wifiPairCode}
                    onChange={(e) => setWifiPairCode(e.target.value)}
                  />
                </label>
              </div>

              <label className="field">
                <span>ワイヤレスデバッグ メイン IP:ポート (必須)</span>
                <input
                  type="text"
                  className="mono"
                  placeholder="192.168.1.25:38421"
                  value={wifiConnectAddr}
                  onChange={(e) => setWifiConnectAddr(e.target.value)}
                />
              </label>

              <button
                type="button"
                className="btn btn-primary btn-block"
                disabled={busy !== null || !wifiConnectAddr.trim()}
                onClick={() => void handleEnableAdbWifi()}
              >
                {busy === "adb-wifi"
                  ? "一時 Wi-Fi 経由で有効化中..."
                  : "一時 Wi-Fi で ADB (5555) を有効化"}
              </button>
            </div>
          )}

          {adbDialogFeedback && (
            <div
              className={`alert ${
                adbDialogFeedback.kind === "ok" ? "alert--ok" : "alert--danger"
              }`}
              role="status"
            >
              {adbDialogFeedback.text}
            </div>
          )}

          <form method="dialog" className="btn-row" style={{ justifyContent: "flex-end" }}>
            <button type="submit" className="btn">
              閉じる
            </button>
          </form>
        </div>
      </dialog>

      {/* Native Modal Dialog: HyperOS 4 & Android 17 Guide */}
      <dialog
        ref={guideDialogRef}
        aria-labelledby={guideTitleId}
        {...({ closedby: "any" } as Record<string, string>)}
      >
        <div className="dialog-body">
          <h1 id={guideTitleId}>POCO F7 (HyperOS 4 / Android 17) セットアップガイド</h1>
          <ol style={{ margin: 0, paddingLeft: 20, fontSize: "0.86rem" }}>
            <li>
              <strong>HyperOS 省電力キル防止:</strong> POCO F7 のコンパニオンアプリの
              「アプリ情報」で <em>バッテリーセーバー → 制限なし</em> と{" "}
              <em>自動起動 → ON</em> に設定してください。
            </li>
            <li>
              <strong>ローカル ADB (127.0.0.1:5555) の有効化（PowerShell 不要）:</strong>{" "}
              スマホ再起動後は、本アプリ右上の <strong>「ADB 5555 有効化 (PS不要)」</strong>{" "}
              ボタンから USB または一時 Wi-Fi で 1 回だけ有効化してください。以降は Wi-Fi OFF の
              4G/5G 回線のみで次回再起動まで操作できます。
            </li>
            <li>
              <strong>HyperOS 入力ブロック対策:</strong> 標準設定の{" "}
              <em>UHID 仮想マウス/キーボード</em>{" "}
              なら「USBデバッグ（セキュリティ設定）」なしでも操作可能です（ポインター解除は{" "}
              <code>Left Alt</code> キー）。
            </li>
            <li>
              <strong>Windows 11 完全非管理者保証:</strong>{" "}
              Strict Relay-Only（TLS 443）＋ <code>ADB_MDNS=0</code> ＋{" "}
              <code>--force-adb-forward</code> により、UAC 昇格やファイアウォール許可ダイアログなしで動作します。
            </li>
          </ol>
          <form method="dialog" className="btn-row" style={{ justifyContent: "flex-end" }}>
            <button type="submit" className="btn btn-primary" autoFocus>
              了解しました
            </button>
          </form>
        </div>
      </dialog>
    </div>
  );
}
