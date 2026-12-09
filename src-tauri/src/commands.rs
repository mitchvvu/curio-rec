use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine;
use serde::Serialize;
use tauri::State;

use curiorec_capture::{
    CaptureSource, ClipTrim, NativeSession, Recorder, RecorderStatus, RecordingConfig,
    RecordingMeta, RecordingSummary, SubtitleCue, WebRecorder, WebRecordingConfig,
};
use curiorec_effects::{
    AutoZoomConfig, BackgroundConfig, CameraOverlayConfig, CursorOverlayConfig, ZoomSegment,
};

use crate::export::{self, ExportStatus, SharedExport};

pub struct AppState {
    pub recorder: Mutex<Option<Recorder>>,
    pub web_recorder: Mutex<Option<WebRecorder>>,
    pub native_recorder: Mutex<Option<NativeSession>>,
    pub recordings_dir: PathBuf,
    pub export: SharedExport,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingDetail {
    pub meta: RecordingMeta,
    pub dir: String,
    pub project_path: Option<String>,
    pub preview_frame: Option<String>,
    pub zoom_segments: Vec<ZoomSegment>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub recordings_dir: String,
    pub engine: String,
    pub debug: bool,
}

fn lock_recorder(state: &AppState) -> std::sync::MutexGuard<'_, Option<Recorder>> {
    state.recorder.lock().unwrap_or_else(|e| e.into_inner())
}

fn lock_web_recorder(state: &AppState) -> std::sync::MutexGuard<'_, Option<WebRecorder>> {
    state.web_recorder.lock().unwrap_or_else(|e| e.into_inner())
}

fn lock_native_recorder(state: &AppState) -> std::sync::MutexGuard<'_, Option<NativeSession>> {
    state
        .native_recorder
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn safe_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id.len() > 64
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("invalid recording id".into());
    }
    Ok(())
}

fn recording_dir(state: &AppState, id: &str) -> Result<PathBuf, String> {
    safe_id(id)?;
    Ok(state.recordings_dir.join(id))
}

fn detail(dir: &Path, meta: RecordingMeta) -> RecordingDetail {
    let preview_frame = meta
        .frames
        .first()
        .map(|frame| dir.join("frames").join(&frame.file))
        .or_else(|| {
            let poster = dir.join("preview.jpg");
            poster.exists().then_some(poster)
        })
        .map(|path| path.to_string_lossy().to_string());
    let project_path = meta.project_path.clone().or_else(|| {
        let project = dir.join(format!("CurioRec-{}.fcproj", meta.id));
        project
            .exists()
            .then(|| project.to_string_lossy().to_string())
    });
    let zoom_segments = curiorec_adapter::zoom_segments(&meta);
    RecordingDetail {
        meta,
        dir: dir.to_string_lossy().to_string(),
        project_path,
        preview_frame,
        zoom_segments,
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureCapabilities {
    pub system_audio: bool,
}

#[tauri::command]
pub fn capture_capabilities() -> CaptureCapabilities {
    CaptureCapabilities {
        system_audio: curiorec_capture::system_audio_supported(),
    }
}

#[tauri::command]
pub fn app_info(state: State<'_, AppState>) -> AppInfo {
    AppInfo {
        name: "Curio Rec".into(),
        version: env!("CARGO_PKG_VERSION").into(),
        recordings_dir: state.recordings_dir.to_string_lossy().to_string(),
        engine: "FilmCraft 0.21.0 (upstream mirror)".into(),
        debug: cfg!(debug_assertions),
    }
}

#[tauri::command]
pub async fn list_capture_sources(
    include_windows: bool,
    with_thumbnails: bool,
) -> Result<Vec<CaptureSource>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        curiorec_capture::sources::list_sources(include_windows, with_thumbnails)
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn list_cameras() -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(curiorec_capture::camera::list_devices)
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn list_microphones() -> Result<Vec<String>, String> {
    tauri::async_runtime::spawn_blocking(curiorec_capture::microphone::list_devices)
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
}

#[tauri::command]
#[allow(
    clippy::too_many_arguments,
    reason = "Tauri commands expose each option as its own argument for the webview"
)]
pub fn start_recording(
    state: State<'_, AppState>,
    source_id: String,
    fps: u32,
    capture_cursor: bool,
    auto_zoom: Option<AutoZoomConfig>,
    cursor_overlay: Option<CursorOverlayConfig>,
    camera: Option<String>,
    microphone: Option<String>,
) -> Result<RecorderStatus, String> {
    let mut slot = lock_recorder(&state);
    if slot
        .as_ref()
        .is_some_and(|recorder| recorder.status().recording)
    {
        return Err("a recording is already running".into());
    }
    if lock_web_recorder(&state).is_some() {
        return Err("a recording is already running".into());
    }
    if lock_native_recorder(&state).is_some() {
        return Err("a recording is already running".into());
    }
    let mut config = RecordingConfig::new(source_id, state.recordings_dir.clone());
    config.fps = fps.clamp(1, 120);
    config.capture_cursor = capture_cursor;
    if let Some(auto_zoom) = auto_zoom {
        config.auto_zoom = auto_zoom;
    }
    if let Some(cursor_overlay) = cursor_overlay {
        config.cursor_overlay = cursor_overlay;
    }
    config.camera = camera
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    config.microphone = microphone
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    let recorder = Recorder::start(config).map_err(|error| error.to_string())?;
    let status = recorder.status();
    *slot = Some(recorder);
    Ok(status)
}

#[tauri::command]
#[allow(
    clippy::too_many_arguments,
    reason = "Tauri commands expose each option as its own argument for the webview"
)]
pub async fn start_native_recording(
    state: State<'_, AppState>,
    source_id: String,
    fps: u32,
    capture_cursor: bool,
    auto_zoom: Option<AutoZoomConfig>,
    cursor_overlay: Option<CursorOverlayConfig>,
    camera: Option<String>,
    microphone: Option<String>,
    system_audio: Option<bool>,
) -> Result<RecorderStatus, String> {
    // Capture startup waits for the first frame so every track shares one clock; run it off the
    // command thread instead of freezing the window.
    {
        if lock_recorder(&state)
            .as_ref()
            .is_some_and(|recorder| recorder.status().recording)
            || lock_web_recorder(&state).is_some()
            || lock_native_recorder(&state).is_some()
        {
            return Err("a recording is already running".into());
        }
    }
    let mut config = RecordingConfig::new(source_id, state.recordings_dir.clone());
    config.fps = fps.clamp(1, 60);
    config.capture_cursor = capture_cursor;
    if let Some(auto_zoom) = auto_zoom {
        config.auto_zoom = auto_zoom;
    }
    if let Some(cursor_overlay) = cursor_overlay {
        config.cursor_overlay = cursor_overlay;
    }
    config.camera = camera
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    config.microphone = microphone
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    config.system_audio = system_audio.unwrap_or(false);

    let session = tauri::async_runtime::spawn_blocking(move || NativeSession::start(config))
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    let status = session.status();
    *lock_native_recorder(&state) = Some(session);
    Ok(status)
}

#[tauri::command]
pub async fn stop_native_recording(state: State<'_, AppState>) -> Result<RecordingDetail, String> {
    let session = lock_native_recorder(&state)
        .take()
        .ok_or_else(|| "no native recording is running".to_string())?;
    let recordings_dir = state.recordings_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let meta = session.stop().map_err(|error| error.to_string())?;
        persist_recording(meta, &recordings_dir)
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub fn abort_native_recording(state: State<'_, AppState>) -> Result<(), String> {
    let session = lock_native_recorder(&state)
        .take()
        .ok_or_else(|| "no native recording is running".to_string())?;
    session.abort();
    Ok(())
}

#[tauri::command]
pub fn recording_status(state: State<'_, AppState>) -> RecorderStatus {
    if let Some(status) = lock_recorder(&state).as_ref().map(Recorder::status)
        && status.recording
    {
        return status;
    }
    if let Some(status) = lock_native_recorder(&state)
        .as_ref()
        .map(NativeSession::status)
        && status.recording
    {
        return status;
    }
    lock_web_recorder(&state)
        .as_ref()
        .map(WebRecorder::status)
        .unwrap_or_default()
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WebRecordingStart {
    pub id: String,
    pub dir: String,
    pub status: RecorderStatus,
}

#[tauri::command]
#[allow(
    clippy::too_many_arguments,
    reason = "Tauri commands expose each option as its own argument for the webview"
)]
pub fn start_web_recording(
    state: State<'_, AppState>,
    source: CaptureSource,
    width: u32,
    height: u32,
    fps: u32,
    capture_cursor: bool,
    auto_zoom: Option<AutoZoomConfig>,
    cursor_overlay: Option<CursorOverlayConfig>,
    camera: Option<String>,
    microphone: Option<String>,
) -> Result<WebRecordingStart, String> {
    if width == 0 || height == 0 {
        return Err("the browser returned an empty video size".into());
    }
    if lock_recorder(&state)
        .as_ref()
        .is_some_and(|recorder| recorder.status().recording)
    {
        return Err("a recording is already running".into());
    }
    if lock_web_recorder(&state).is_some() {
        return Err("a recording is already running".into());
    }
    if lock_native_recorder(&state).is_some() {
        return Err("a recording is already running".into());
    }

    let mut config = WebRecordingConfig::new(source, width, height, state.recordings_dir.clone());
    config.fps = fps.clamp(1, 120);
    config.capture_cursor = capture_cursor;
    if let Some(auto_zoom) = auto_zoom {
        config.auto_zoom = auto_zoom;
    }
    if let Some(cursor_overlay) = cursor_overlay {
        config.cursor_overlay = cursor_overlay;
    }
    config.camera = camera
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    config.microphone = microphone
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());

    let recorder = WebRecorder::start(config).map_err(|error| error.to_string())?;
    let start = WebRecordingStart {
        id: recorder.id().to_string(),
        dir: recorder.output_dir().to_string_lossy().to_string(),
        status: recorder.status(),
    };
    *lock_web_recorder(&state) = Some(recorder);
    Ok(start)
}

#[tauri::command]
pub fn append_web_recording_chunk(
    state: State<'_, AppState>,
    id: String,
    chunk: String,
) -> Result<(), String> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(chunk.as_bytes())
        .map_err(|error| format!("invalid recording chunk: {error}"))?;
    let mut slot = lock_web_recorder(&state);
    let recorder = slot
        .as_mut()
        .ok_or_else(|| "no web recording is running".to_string())?;
    if recorder.id() != id {
        return Err("recording id does not match".into());
    }
    recorder.append(&bytes).map_err(|error| error.to_string())
}

#[tauri::command]
pub fn set_web_recording_video_offset(
    state: State<'_, AppState>,
    id: String,
    offset_ms: u64,
) -> Result<(), String> {
    let mut slot = lock_web_recorder(&state);
    let recorder = slot
        .as_mut()
        .ok_or_else(|| "no web recording is running".to_string())?;
    if recorder.id() != id {
        return Err("recording id does not match".into());
    }
    recorder.set_video_offset(offset_ms);
    Ok(())
}

#[tauri::command]
pub async fn stop_web_recording(
    state: State<'_, AppState>,
    id: String,
) -> Result<RecordingDetail, String> {
    let recorder = {
        let mut slot = lock_web_recorder(&state);
        if slot.as_ref().is_none_or(|recorder| recorder.id() != id) {
            return Err("no matching web recording is running".into());
        }
        slot.take().expect("web recorder checked above")
    };
    let recordings_dir = state.recordings_dir.clone();
    tauri::async_runtime::spawn_blocking(move || finish_web_recording(recorder, &recordings_dir))
        .await
        .map_err(|error| error.to_string())?
}

#[tauri::command]
pub fn abort_web_recording(state: State<'_, AppState>, id: String) -> Result<(), String> {
    let recorder = {
        let mut slot = lock_web_recorder(&state);
        if slot.as_ref().is_none_or(|recorder| recorder.id() != id) {
            return Err("no matching web recording is running".into());
        }
        slot.take().expect("web recorder checked above")
    };
    recorder.abort();
    Ok(())
}

#[tauri::command]
pub async fn stop_recording(state: State<'_, AppState>) -> Result<RecordingDetail, String> {
    let recorder = lock_recorder(&state)
        .take()
        .ok_or_else(|| "no recording is running".to_string())?;
    let recordings_dir = state.recordings_dir.clone();
    tauri::async_runtime::spawn_blocking(move || finish_recording(recorder, &recordings_dir))
        .await
        .map_err(|error| error.to_string())?
}

fn finish_recording(recorder: Recorder, recordings_dir: &Path) -> Result<RecordingDetail, String> {
    let meta = recorder.stop().map_err(|error| error.to_string())?;
    persist_recording(meta, recordings_dir)
}

fn finish_web_recording(
    recorder: WebRecorder,
    recordings_dir: &Path,
) -> Result<RecordingDetail, String> {
    let meta = recorder.stop().map_err(|error| error.to_string())?;
    persist_recording(meta, recordings_dir)
}

fn persist_recording(
    mut meta: RecordingMeta,
    recordings_dir: &Path,
) -> Result<RecordingDetail, String> {
    let dir = recordings_dir.join(&meta.id);
    // Both frame-sequence recordings and native MP4 recordings become real FilmCraft projects:
    // the adapter references the movie file for native recordings.
    if meta.frames.is_empty() && meta.video.is_none() {
        meta.project_path = None;
    } else {
        let project =
            curiorec_adapter::write_project(&meta, &dir).map_err(|error| error.to_string())?;
        meta.project_path = Some(project.to_string_lossy().to_string());
    }
    curiorec_adapter::sidecar_json(&meta, &dir).map_err(|error| error.to_string())?;
    curiorec_capture::write_meta(&dir, &meta).map_err(|error| error.to_string())?;
    Ok(detail(&dir, meta))
}

#[tauri::command]
pub fn list_recordings(state: State<'_, AppState>) -> Result<Vec<RecordingSummary>, String> {
    curiorec_capture::list_recordings(&state.recordings_dir).map_err(|error| error.to_string())
}

#[tauri::command]
pub fn get_recording(state: State<'_, AppState>, id: String) -> Result<RecordingDetail, String> {
    let dir = recording_dir(&state, &id)?;
    let meta = curiorec_capture::read_meta(&dir).map_err(|error| error.to_string())?;
    Ok(detail(&dir, meta))
}

#[tauri::command]
pub fn update_recording_effects(
    state: State<'_, AppState>,
    id: String,
    auto_zoom: AutoZoomConfig,
    cursor_overlay: CursorOverlayConfig,
    replan_zoom: Option<bool>,
    background: Option<BackgroundConfig>,
    camera_overlay: Option<CameraOverlayConfig>,
) -> Result<RecordingDetail, String> {
    let dir = recording_dir(&state, &id)?;
    let mut meta = curiorec_capture::read_meta(&dir).map_err(|error| error.to_string())?;
    // Only the planning inputs invalidate hand-edited zoom windows. Follow/ramp/cursor changes
    // keep them. The explicit "re-plan" action forces a fresh plan.
    let planning_changed = meta.auto_zoom.enabled != auto_zoom.enabled
        || meta.auto_zoom.target_zoom != auto_zoom.target_zoom
        || meta.auto_zoom.padding != auto_zoom.padding
        || meta.auto_zoom.min_hold_ms != auto_zoom.min_hold_ms
        || meta.auto_zoom.max_segment_ms != auto_zoom.max_segment_ms
        || meta.auto_zoom.idle_split_ms != auto_zoom.idle_split_ms
        || meta.auto_zoom.click_weight != auto_zoom.click_weight;
    meta.auto_zoom = auto_zoom;
    meta.cursor_overlay = cursor_overlay.sane();
    if let Some(background) = background {
        meta.background = background.sane();
    }
    if let Some(camera_overlay) = camera_overlay {
        meta.camera_overlay = camera_overlay.sane();
    }
    if planning_changed || replan_zoom.unwrap_or(false) {
        meta.zoom_segments = None;
    }
    rebuild(&dir, &mut meta)
}

#[tauri::command]
pub fn update_recording_trim(
    state: State<'_, AppState>,
    id: String,
    trim: Option<ClipTrim>,
) -> Result<RecordingDetail, String> {
    let dir = recording_dir(&state, &id)?;
    let mut meta = curiorec_capture::read_meta(&dir).map_err(|error| error.to_string())?;
    if let Some(value) = trim {
        let duration = meta.full_duration_ms();
        if value.start_ms >= value.end_ms || value.end_ms > duration {
            return Err("invalid trim range".into());
        }
    }
    meta.trim = trim;
    rebuild(&dir, &mut meta)
}

#[tauri::command]
pub fn update_recording_zoom_segments(
    state: State<'_, AppState>,
    id: String,
    segments: Vec<ZoomSegment>,
) -> Result<RecordingDetail, String> {
    let dir = recording_dir(&state, &id)?;
    let mut meta = curiorec_capture::read_meta(&dir).map_err(|error| error.to_string())?;
    let duration = meta.full_duration_ms();
    let mut segments: Vec<ZoomSegment> = segments
        .into_iter()
        .filter_map(|mut segment| {
            segment.start_ms = segment.start_ms.min(duration);
            segment.end_ms = segment.end_ms.min(duration);
            segment.zoom = segment.zoom.clamp(1.0, 4.0);
            segment.center_x = segment.center_x.clamp(0.0, 1.0);
            segment.center_y = segment.center_y.clamp(0.0, 1.0);
            (segment.end_ms > segment.start_ms).then_some(segment)
        })
        .collect();
    segments.sort_by_key(|segment| segment.start_ms);
    meta.zoom_segments = Some(segments);
    rebuild(&dir, &mut meta)
}

/// Keep cues inside the recording, drop empty/invalid blocks and order them for the timeline.
fn normalize_subtitles(mut cues: Vec<SubtitleCue>, duration: u64) -> Vec<SubtitleCue> {
    let duration = duration.max(1);
    for cue in &mut cues {
        cue.start_ms = cue.start_ms.min(duration.saturating_sub(1));
        cue.end_ms = cue.end_ms.min(duration);
        cue.text = cue.text.trim_end().to_string();
    }
    cues.retain(|cue| cue.end_ms > cue.start_ms && !cue.text.trim().is_empty());
    cues.sort_by_key(|cue| cue.start_ms);
    cues
}

/// Subtitles only touch `meta.json` and the sidecar, so skip the (costlier) project rebuild.
fn save_subtitles(dir: &Path, meta: RecordingMeta) -> Result<RecordingDetail, String> {
    curiorec_capture::write_meta(dir, &meta).map_err(|error| error.to_string())?;
    curiorec_adapter::sidecar_json(&meta, dir).map_err(|error| error.to_string())?;
    Ok(detail(dir, meta))
}

#[tauri::command]
pub fn update_recording_subtitles(
    state: State<'_, AppState>,
    id: String,
    subtitles: Vec<SubtitleCue>,
) -> Result<RecordingDetail, String> {
    let dir = recording_dir(&state, &id)?;
    let mut meta = curiorec_capture::read_meta(&dir).map_err(|error| error.to_string())?;
    meta.subtitles = normalize_subtitles(subtitles, meta.full_duration_ms());
    save_subtitles(&dir, meta)
}

#[tauri::command]
pub fn import_recording_subtitles(
    state: State<'_, AppState>,
    id: String,
    content: String,
) -> Result<RecordingDetail, String> {
    let dir = recording_dir(&state, &id)?;
    let mut meta = curiorec_capture::read_meta(&dir).map_err(|error| error.to_string())?;
    let (trim_start, _) = meta.trim_bounds();
    let mut cues = curiorec_capture::srt::parse_srt(&content);
    for cue in &mut cues {
        cue.start_ms += trim_start;
        cue.end_ms += trim_start;
    }
    meta.subtitles = normalize_subtitles(cues, meta.full_duration_ms());
    save_subtitles(&dir, meta)
}

#[tauri::command]
pub fn export_recording_srt(state: State<'_, AppState>, id: String) -> Result<String, String> {
    let dir = recording_dir(&state, &id)?;
    let meta = curiorec_capture::read_meta(&dir).map_err(|error| error.to_string())?;
    let (trim_start, _) = meta.trim_bounds();
    let body = curiorec_capture::srt::format_srt(&meta.subtitles, -(trim_start as i64));
    if body.trim().is_empty() {
        return Err("this recording has no subtitles".into());
    }
    let exports = dir.join("exports");
    std::fs::create_dir_all(&exports).map_err(|error| error.to_string())?;
    let path = exports.join(format!("CurioRec-{}.srt", meta.id));
    std::fs::write(&path, body).map_err(|error| error.to_string())?;
    Ok(path.to_string_lossy().to_string())
}

fn rebuild(dir: &Path, meta: &mut RecordingMeta) -> Result<RecordingDetail, String> {
    curiorec_capture::write_meta(dir, meta).map_err(|error| error.to_string())?;
    if meta.frames.is_empty() && meta.video.is_none() {
        meta.project_path = None;
    } else {
        let project =
            curiorec_adapter::write_project(meta, dir).map_err(|error| error.to_string())?;
        meta.project_path = Some(project.to_string_lossy().to_string());
    }
    curiorec_adapter::sidecar_json(meta, dir).map_err(|error| error.to_string())?;
    curiorec_capture::write_meta(dir, meta).map_err(|error| error.to_string())?;
    Ok(detail(dir, meta.clone()))
}

#[tauri::command]
pub fn start_export(
    state: State<'_, AppState>,
    id: String,
    format: String,
    include_effects: bool,
    burn_subtitles: Option<bool>,
) -> Result<(), String> {
    let dir = recording_dir(&state, &id)?;
    let meta = curiorec_capture::read_meta(&dir).map_err(|error| error.to_string())?;
    export::start(
        meta,
        dir,
        format,
        include_effects,
        burn_subtitles.unwrap_or(false),
        state.export.clone(),
    )
}

#[tauri::command]
pub fn export_status(state: State<'_, AppState>) -> ExportStatus {
    state
        .export
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

#[tauri::command]
pub fn delete_recording(state: State<'_, AppState>, id: String) -> Result<(), String> {
    if lock_recorder(&state)
        .as_ref()
        .is_some_and(|recorder| recorder.id() == id.as_str())
        || lock_web_recorder(&state)
            .as_ref()
            .is_some_and(|recorder| recorder.id() == id.as_str())
    {
        return Err("stop the recording before deleting it".into());
    }
    let dir = recording_dir(&state, &id)?;
    if dir.exists() {
        std::fs::remove_dir_all(dir).map_err(|error| error.to_string())?;
    }
    Ok(())
}

#[tauri::command]
pub fn reveal_in_folder(path: String) -> Result<(), String> {
    let path = PathBuf::from(path);
    if !path.exists() {
        return Err("the path no longer exists".into());
    }
    #[cfg(windows)]
    {
        let arg = if path.is_file() {
            format!("/select,{}", path.display())
        } else {
            path.display().to_string()
        };
        std::process::Command::new("explorer")
            .arg(arg)
            .spawn()
            .map_err(|error| error.to_string())?;
    }
    #[cfg(target_os = "macos")]
    {
        let mut command = std::process::Command::new("open");
        if path.is_file() {
            command.arg("-R");
        }
        command
            .arg(path)
            .spawn()
            .map_err(|error| error.to_string())?;
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(path)
            .spawn()
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}
