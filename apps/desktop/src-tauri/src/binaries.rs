//! Binary discovery (`scrcpy v5.x`, `adb 37.x`) and Windows 11 non-admin environment diagnostics.

use std::path::PathBuf;
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::storage::PortableStorage;

#[cfg(target_os = "windows")]
const SCRCPY_BIN: &str = "scrcpy.exe";
#[cfg(not(target_os = "windows"))]
const SCRCPY_BIN: &str = "scrcpy";

#[cfg(target_os = "windows")]
const ADB_BIN: &str = "adb.exe";
#[cfg(not(target_os = "windows"))]
const ADB_BIN: &str = "adb";

/// Resolved paths to bundled or fallback `scrcpy` and `adb` executables.
#[derive(Debug, Clone)]
pub struct ResolvedBinaries {
    pub scrcpy_path: Option<PathBuf>,
    pub adb_path: Option<PathBuf>,
}

/// Diagnostic snapshot shown in the UI so the user can verify zero-admin portable readiness.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnvironmentDiagnostics {
    pub os_name: String,
    pub arch: String,
    pub is_portable_mode: bool,
    pub data_dir: String,
    pub adb_home_dir: String,
    pub non_admin_manifest_enforced: bool,
    pub scrcpy_found: bool,
    pub scrcpy_path: Option<String>,
    pub scrcpy_version: Option<String>,
    pub adb_found: bool,
    pub adb_path: Option<String>,
    pub adb_version: Option<String>,
    pub warnings: Vec<String>,
}

/// Locates `scrcpy` and `adb`, prioritizing bundled portable `<exe_dir>/bin/` before system PATH.
pub fn resolve_binaries() -> ResolvedBinaries {
    let mut candidate_dirs: Vec<PathBuf> = Vec::new();

    if let Ok(exe_path) = std::env::current_exe() {
        if let Some(exe_dir) = exe_path.parent() {
            candidate_dirs.push(exe_dir.join("bin"));
            candidate_dirs.push(exe_dir.join("resources").join("bin"));
            // Dev mode fallback when running from target/debug
            if let Some(parent1) = exe_dir.parent() {
                if let Some(parent2) = parent1.parent() {
                    candidate_dirs.push(parent2.join("apps/desktop/src-tauri/resources/bin"));
                }
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidate_dirs.push(cwd.join("bin"));
        candidate_dirs.push(cwd.join("resources").join("bin"));
        candidate_dirs.push(cwd.join("apps/desktop/src-tauri/resources/bin"));
    }

    let scrcpy_path = find_binary(SCRCPY_BIN, &candidate_dirs);
    let adb_path = find_binary(ADB_BIN, &candidate_dirs);

    ResolvedBinaries {
        scrcpy_path,
        adb_path,
    }
}

fn find_binary(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    for dir in dirs {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    // Fall back to system PATH without modifying system environment variables.
    if let Ok(path_var) = std::env::var("PATH") {
        for entry in std::env::split_paths(&path_var) {
            let candidate = entry.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Collects environment and bundled tool diagnostics.
pub fn collect_diagnostics(storage: &PortableStorage) -> EnvironmentDiagnostics {
    let bins = resolve_binaries();
    let scrcpy_version = bins
        .scrcpy_path
        .as_ref()
        .and_then(|p| run_version_probe(p, &["--version"]));
    let adb_version = bins
        .adb_path
        .as_ref()
        .and_then(|p| run_version_probe(p, &["version"]));

    let mut warnings = Vec::new();
    if bins.scrcpy_path.is_none() {
        warnings.push(
            "scrcpy v5.1 が見つかりません。scripts/fetch-binaries.ps1 を実行するか、ポータブルZIPの bin/ フォルダに scrcpy を配置してください。"
                .to_string(),
        );
    }
    if bins.adb_path.is_none() {
        warnings.push(
            "adb (Platform-Tools 37.x) が見つかりません。scrcpy v5.1 公式ZIPに含まれる adb.exe を bin/ に配置してください。"
                .to_string(),
        );
    }

    EnvironmentDiagnostics {
        os_name: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        is_portable_mode: storage.is_portable_mode(),
        data_dir: storage.data_dir().display().to_string(),
        adb_home_dir: storage.adb_home_dir().display().to_string(),
        non_admin_manifest_enforced: true,
        scrcpy_found: bins.scrcpy_path.is_some(),
        scrcpy_path: bins.scrcpy_path.map(|p| p.display().to_string()),
        scrcpy_version,
        adb_found: bins.adb_path.is_some(),
        adb_path: bins.adb_path.map(|p| p.display().to_string()),
        adb_version,
        warnings,
    }
}

fn run_version_probe(path: &PathBuf, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new(path);
    cmd.args(args);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let output = cmd.output().ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout.lines().next().map(|s| s.trim().to_string())
}
