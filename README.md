# POCO Remote (`sc8z35a-collab/A-V`)

**Windows 11 最新環境（26H2）においてダウンロードから日常利用まで完全に管理者権限（UAC）不要**で動作し、**PC（Wi-Fi 接続）↔ POCO F7（HyperOS 4 / Android 17 / Wi-Fi 未接続の 4G・5G モバイル回線）** 間をエンドツーエンド暗号化（E2EE）トンネルで結んで低遅延・高画質リモート操作できるデスクトップ＆Android コンパニオンシステムです。

## 主な特長

- **Windows 11 完全非管理者（UAC ゼロ）設計**
  - **ポータブル ZIP 配布**：解凍して `POCO-Remote.exe` をダブルクリックするだけ。インストーラー・レジストリ（`HKLM`）・`Program Files` 書込一切なし。
  - **明示的 `asInvoker` マニフェスト**＋OS 標準 WebView2 活用（VC++ / .NET 追加導入不要）。
  - **ドライバゼロ**：VPN 仮想 NIC（TUN/TAP）も Xiaomi USB ドライバも不要。
  - **Windows Defender ファイアウォール UAC 回避**：標準で `StrictRelayOnly`（`iroh` の `clear_ip_transports()` により TLS 443 アウトバウンド専用）＋ `127.0.0.1` ループバック限定プロキシ ＋ `ADB_MDNS=0` ＋ `scrcpy --force-adb-forward` を採用。
- **POCO F7（Snapdragon 8s Gen 4 / HyperOS 4 / Android 17）最適化**
  - **公式 `scrcpy v5.1`（Windows GPU ハードウェアデコード / Android 17 仮想ディスプレイ対応）＋ `adb 37.0.4`** を SHA-256 検証のうえビルド時同梱。
  - **HyperOS 4 の `INJECT_EVENTS` 入力ブロック対策**：デフォルトで **UHID 仮想マウス／キーボード（`--mouse=uhid --keyboard=uhid`）** に対応し、SIM・Xiaomi アカウントが必要な「USBデバッグ（セキュリティ設定）」なしでも操作可能（エラー自動検知＆ワンクリック切替付き）。
  - **4G/5G モバイル回線プリセット**：HEVC (H.265) / AV1 ハードウェアエンコード＋60〜120fps プリセット、RTT・回線種別・バッテリーのリアルタイム監視。
- **ゼロトラスト相互認証（Ed25519 + TLS 1.3 E2EE）**
  - QR コード / ペアリング URI による公開鍵ピン留め＋6 桁確認コード（SAS）検証。
  - POCO F7 側の常駐通知に **1 タップ緊急切断（Emergency Disconnect）** ボタンを搭載。

## リポジトリ構成

```text
A-V/
├── crates/tunnel-core/           # PC & Android 共有の Rust E2EE QUIC/Relay トンネルコア (iroh 1.7.0 + UniFFI 0.33.0)
├── apps/desktop/                 # Windows 11 Tauri v2 + React/TypeScript デスクトップアプリ
├── apps/android-companion/       # POCO F7 向け Android 17 (API 37) / HyperOS 4 コンパニオン APK (Kotlin + Compose)
├── scripts/
│   ├── fetch-binaries.ps1        # 公式 scrcpy v5.1 + adb 37.0.4 の SHA-256 検証付き自動取得 (非管理者)
│   ├── build-portable-zip.ps1    # Windows 11 完全ポータブル ZIP 生成スクリプト
│   └── build-android-native.sh   # Rust arm64-v8a クロスコンパイル & UniFFI Kotlin バインディング生成
└── .github/workflows/build.yml   # 自動テスト・Win11 ポータブル ZIP & Android 17 APK ビルド CI
```

## ビルド手順

### 1. テスト実行（オフライン E2EE リレー結合テスト含む）

```bash
cargo test -p tunnel-core -- --nocapture
cargo test -p poco-remote-desktop -- --nocapture
cd apps/desktop && pnpm install --frozen-lockfile && pnpm build
```

### 2. Windows 11 ポータブル ZIP ビルド（Windows 11 標準ユーザーで実行可能）

```powershell
./scripts/build-portable-zip.ps1 -Arch win64 -Version 0.1.0
```

出力：`dist-portable/POCO-Remote-v0.1.0-win64-portable.zip`（解凍して `POCO-Remote.exe` を起動するだけ）

### 3. POCO F7（Android 17 / arm64-v8a）コンパニオン APK ビルド

```bash
./scripts/build-android-native.sh
cd apps/android-companion && ./gradlew assembleDebug
```

## モバイル回線（Wi-Fi 未接続の POCO F7）での運用メモ

1. コンパニオン APK を POCO F7 にインストールし、アプリ内の **「HyperOS 4 バックグラウンド保護チェック」** からバッテリー制限なし・自動起動を有効にします。
2. Android OS の仕様上、スマホを再起動すると端末内 `adbd` のローカル TCP ポート（`127.0.0.1:5555`）が閉じます。再起動後は一度だけ USB 接続または一時的な Wi-Fi 接続で `adb tcpip 5555` を有効にしてください（一度有効化すれば、以降は Wi-Fi をオフにしたまま次回再起動まで 4G/5G 回線のみで操作できます）。
3. PC アプリと POCO F7 アプリで QR / ペアリングチケットを交換し、同一の 6 桁確認コードを確認してから「E2EE 暗号化トンネルを接続」→「リモート画面を起動」を押すと操作が始まります。