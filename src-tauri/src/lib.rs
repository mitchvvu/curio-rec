mod commands;
mod export;

use std::sync::Mutex;

use tauri::webview::{PermissionKind, PermissionResponse};
use tauri::Manager;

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
        recordings_dir: recordings,
        export: export::shared(),
    };
    app.manage(state);

    // The window is declared with `create: false` so it can be built here with the extra
    // WebView2 arguments that make `getDisplayMedia` skip its picker.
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

/// Makes WebView2's `getDisplayMedia` auto-select a capture source instead of showing the
/// "choose what to share" picker.
///
/// Chromium only auto-selects when the switch value is a substring of the source name, and those
/// names are localized. `屏幕` matches both `整个屏幕` and `屏幕 1` (whole desktop and individual
/// monitors) on Chinese Windows; English keeps the documented `Entire screen`. The
/// `msWebOOUI`/`msPdfOOUI`/`msSmartScreenProtection` features are repeats of wry's defaults, which
/// this switch string replaces.
fn screen_capture_browser_args() -> String {
    const WRY_DEFAULT_FEATURES: &str =
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";
    let source = if ui_language_is_chinese() {
        "屏幕"
    } else {
        "Entire screen"
    };
    format!(
        "{WRY_DEFAULT_FEATURES} --auto-select-desktop-capture-source=\"{source}\" --use-fake-ui-for-media-stream"
    )
}

/// The low 10 bits of a Windows LANGID are the primary language id; 0x04 is Chinese.
#[cfg(windows)]
fn ui_language_is_chinese() -> bool {
    unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() & 0x03ff == 0x04 }
}

#[cfg(not(windows))]
fn ui_language_is_chinese() -> bool {
    false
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
            commands::list_capture_sources,
            commands::list_cameras,
            commands::list_microphones,
            commands::start_recording,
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
