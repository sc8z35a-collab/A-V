<#
.SYNOPSIS
  Downloads official Genymobile/scrcpy v5.1 (which bundles Android SDK Platform-Tools adb 37.0.4)
  and verifies SHA-256 checksums before extracting into apps/desktop/src-tauri/resources/bin.
  Requires ZERO administrator privileges on Windows 11.
#>
[CmdletBinding()]
param(
    [ValidateSet("win64", "winarm64")]
    [string]$Arch = "win64",

    [string]$OutDir = ""
)

$ErrorActionPreference = "Stop"

$RepoRoot = Resolve-Path (Join-Path $PSScriptRoot "..")
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $RepoRoot "apps\desktop\src-tauri\resources\bin"
}

$ScrcpyVersion = "v5.1"
$Checksums = @{
    "win64"    = "c605b06a5875f54dcceecc499dcee0eca0e3102ecfacf738660c12dbcbdc78d4"
    "winarm64" = "d8ef91552640f896fd79a8d09e0ed7b8dac7fc43263e26e4203b680c7a87ddc"
}

$ArchiveName = "scrcpy-$Arch-$ScrcpyVersion.zip"
$DownloadUrl = "https://github.com/Genymobile/scrcpy/releases/download/$ScrcpyVersion/$ArchiveName"
$ExpectedHash = $Checksums[$Arch]

$TempRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("poco-remote-fetch-" + [Guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $TempRoot -Force | Out-Null

try {
    $ZipPath = Join-Path $TempRoot $ArchiveName
    Write-Host "[1/3] Downloading official $ArchiveName from GitHub..." -ForegroundColor Cyan
    Invoke-WebRequest -Uri $DownloadUrl -OutFile $ZipPath -UseBasicParsing

    Write-Host "[2/3] Verifying SHA-256 digest..." -ForegroundColor Cyan
    $ActualHash = (Get-FileHash -Path $ZipPath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($ActualHash -ne $ExpectedHash) {
        throw "SHA-256 mismatch for $ArchiveName!`nExpected: $ExpectedHash`nActual:   $ActualHash"
    }
    Write-Host "      SHA-256 OK: $ActualHash" -ForegroundColor Green

    $ExtractDir = Join-Path $TempRoot "extracted"
    Expand-Archive -Path $ZipPath -DestinationPath $ExtractDir -Force

    $InnerDir = Get-ChildItem -Path $ExtractDir -Directory | Select-Object -First 1
    if (-not $InnerDir) {
        throw "Unexpected archive layout in $ArchiveName"
    }

    Write-Host "[3/3] Installing portable binaries to $OutDir ..." -ForegroundColor Cyan
    if (Test-Path $OutDir) {
        Remove-Item -Path $OutDir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
    Copy-Item -Path (Join-Path $InnerDir.FullName "*") -Destination $OutDir -Recurse -Force

    $ScrcpyExe = Join-Path $OutDir "scrcpy.exe"
    $AdbExe = Join-Path $OutDir "adb.exe"
    if (-not (Test-Path $ScrcpyExe) -or -not (Test-Path $AdbExe)) {
        throw "Expected scrcpy.exe and adb.exe in $OutDir"
    }

    Write-Host "Done! Bundled scrcpy $ScrcpyVersion + adb 37.0.4 are ready (zero admin rights used)." -ForegroundColor Green
}
finally {
    if (Test-Path $TempRoot) {
        Remove-Item -Path $TempRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}
