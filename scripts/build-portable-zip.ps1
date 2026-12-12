<#
.SYNOPSIS
  Builds a 100% non-admin Windows 11 portable ZIP package of POCO Remote
  bundling the Tauri v2 asInvoker binary + official scrcpy v5.1 + adb 37.0.4.
#>
[CmdletBinding()]
param(
    [ValidateSet("win64", "winarm64")]
    [string]$Arch = "win64",

    [string]$Version = "0.1.4",

    [switch]$SkipBinaryFetch
)

$ErrorActionPreference = "Stop"
$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
$DesktopDir = Join-Path $RepoRoot "apps\desktop"
$BinSourceDir = Join-Path $RepoRoot "apps\desktop\src-tauri\resources\bin"

if (-not $SkipBinaryFetch) {
    & (Join-Path $PSScriptRoot "fetch-binaries.ps1") -Arch $Arch -OutDir $BinSourceDir
}

Write-Host "[1/4] Building React/TypeScript frontend..." -ForegroundColor Cyan
Push-Location $DesktopDir
try {
    pnpm install --frozen-lockfile
    pnpm build
}
finally {
    Pop-Location
}

Write-Host "[2/4] Building Tauri v2 Rust backend (release, asInvoker manifest)..." -ForegroundColor Cyan
Push-Location $RepoRoot
try {
    $Target = if ($Arch -eq "winarm64") { "aarch64-pc-windows-msvc" } else { "x86_64-pc-windows-msvc" }
    cargo build --release --manifest-path (Join-Path $RepoRoot "Cargo.toml") -p poco-remote-desktop --features custom-protocol --target $Target
    $ExePath = Join-Path $RepoRoot "target\$Target\release\poco-remote.exe"
    if (-not (Test-Path $ExePath)) {
        throw "Built binary not found at $ExePath"
    }
}
finally {
    Pop-Location
}

Write-Host "[3/4] Assembling portable folder..." -ForegroundColor Cyan
$DistRoot = Join-Path $RepoRoot "dist-portable"
$StageName = "POCO-Remote-v$Version-$Arch-portable"
$StageDir = Join-Path $DistRoot $StageName
$ZipPath = Join-Path $DistRoot "$StageName.zip"

if (Test-Path $StageDir) { Remove-Item $StageDir -Recurse -Force }
if (Test-Path $ZipPath) { Remove-Item $ZipPath -Force }
New-Item -ItemType Directory -Path (Join-Path $StageDir "bin") -Force | Out-Null

Copy-Item -Path $ExePath -Destination (Join-Path $StageDir "POCO-Remote.exe") -Force
Copy-Item -Path (Join-Path $BinSourceDir "*") -Destination (Join-Path $StageDir "bin") -Recurse -Force

# Marker file tells POCO-Remote.exe to store all keys/config/ADB keys in ./portable_data/
Set-Content -Path (Join-Path $StageDir ".portable") -Value "portable=true" -Encoding ASCII

$ReadmeText = @"
============================================================
POCO Remote v$Version (Windows 11 完全非管理者ポータブル版)
============================================================
- 管理者権限 (UAC) 不要 / インストーラー不要 / ドライバ不要
- 好きなフォルダ (デスクトップ・ダウンロード等) に解凍し、
  POCO-Remote.exe をダブルクリックするだけで起動します。
- 設定・Ed25519認証鍵・ADB鍵はすべて同フォルダ内の
  portable_data/ に保存されます（レジストリ書込なし）。
- ファイアウォール警告を避けるため、初期設定では
  「Strict Relay-Only (TLS 443 アウトバウンド専用)」と
  「ADB_MDNS=0」「--force-adb-forward」が有効になっています。

同梱ツール (公式SHA-256検証済み):
- Genymobile scrcpy v5.1 (GPUハードウェアデコード / Android 17対応)
- Android SDK Platform-Tools adb 37.0.4
"@
Set-Content -Path (Join-Path $StageDir "README-JP.txt") -Value $ReadmeText -Encoding UTF8

Write-Host "[4/4] Creating portable ZIP and SHA-256 checksum..." -ForegroundColor Cyan
Compress-Archive -Path $StageDir -DestinationPath $ZipPath -CompressionLevel Optimal
$ZipHash = (Get-FileHash -Path $ZipPath -Algorithm SHA256).Hash.ToLowerInvariant()
Set-Content -Path "$ZipPath.sha256" -Value "$ZipHash  $(Split-Path $ZipPath -Leaf)" -Encoding ASCII

Write-Host "Portable ZIP built successfully: $ZipPath" -ForegroundColor Green
Write-Host "SHA-256: $ZipHash" -ForegroundColor Green
