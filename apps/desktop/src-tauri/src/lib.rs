//! Tauri v2 library entrypoint for POCO Remote Desktop.

pub mod binaries;
pub mod commands;
pub mod scrcpy_runner;
pub mod storage;

use commands::AppState;

/// Launches the Tauri v2 desktop application.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "poco_remote_desktop=info,tunnel_core=info".into()),
        )
        .init();

    let app_state = AppState::initialize().expect("failed initializing user-space app state");

    tauri::Builder::default()
        .manage(app_state)
        .invoke_handler(tauri::generate_handler![
            commands::get_app_state,
            commands::get_environment_diagnostics,
            commands::create_pc_pairing_qr,
            commands::import_phone_pairing_ticket,
            commands::remove_paired_phone,
            commands::select_paired_phone,
            commands::update_settings,
            commands::connect_tunnel,
            commands::disconnect_tunnel,
            commands::launch_scrcpy,
            commands::stop_scrcpy,
            commands::send_remote_key,
            commands::enable_phone_adb_usb,
            commands::enable_phone_adb_wifi,
        ])
        .run(tauri::generate_context!())
        .expect("error while running POCO Remote desktop application");
}
