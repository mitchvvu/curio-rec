mod commands;
mod export;

use std::sync::Mutex;

use tauri::Manager;
use tauri::webview::{PermissionKind, PermissionResponse};

use commands::AppState;

fn setup_app<R: tauri::Runtime>(
    app: &mut tauri::App<R>,
) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let base = app.path().app_data_dir()?;
    let recordings = base.join("recordings");
    std::fs::create_dir_all(&recordings)?;
    let state: AppState = AppState {
        recorder: Mutex::new(None),
        web_recorder: Mutex::new(None),
        native_recorder: Mutex::new(None),
        recordings_dir: recordings,
        export: export::shared(),
    };
    app.manage(state);

    // The window is declared with `create: false` so it can be built here with the extra
    // WebView2 arguments wry normally passes, which `additional_browser_args` replaces.
    let window_config = app
        .config()
        .app
        .windows
        .iter()
        .find(|window| window.label == "main")
        .cloned();
    if let Some(window_config) = window_config {
        #[allow(unused_mut)]
        let mut builder = tauri::WebviewWindowBuilder::from_config(app.handle(), &window_config)?;
        #[cfg(windows)]
        {
            builder = builder.additional_browser_args(&screen_capture_browser_args());
        }
        builder.build()?;
    }
    Ok(())
}

/// Keeps wry's default WebView2 features when `additional_browser_args` overrides the flag
/// string. `getDisplayMedia` is left to show WebView2's own source picker so the user can pick
/// the exact monitor; `--auto-select-desktop-capture-source` always grabs the first source whose
/// name matches, which ignores the in-app monitor selection.
fn screen_capture_browser_args() -> String {
    "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection".to_string()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .on_permission_request(|_, kind| match kind {
            PermissionKind::DisplayCapture => PermissionResponse::Allow,
            _ => PermissionResponse::Default,
        })
        .setup(setup_app)
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::capture_capabilities,
            commands::list_capture_sources,
            commands::list_cameras,
            commands::list_microphones,
            commands::start_recording,
            commands::start_native_recording,
            commands::stop_native_recording,
            commands::abort_native_recording,
            commands::recording_status,
            commands::stop_recording,
            commands::start_web_recording,
            commands::append_web_recording_chunk,
            commands::set_web_recording_video_offset,
            commands::stop_web_recording,
            commands::abort_web_recording,
            commands::list_recordings,
            commands::get_recording,
            commands::update_recording_effects,
            commands::update_recording_trim,
            commands::update_recording_zoom_segments,
            commands::update_recording_subtitles,
            commands::import_recording_subtitles,
            commands::export_recording_srt,
            commands::start_export,
            commands::export_status,
            commands::delete_recording,
            commands::reveal_in_folder,
        ])
        .run(tauri::generate_context!())
        .expect("error while running CurioRec");
}
