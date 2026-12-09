//! Screen/window capture and cursor sampling.
//!
//! The capture layer is deliberately separate from the FilmCraft engine: it produces plain,
//! self-describing data (a frame sequence, a cursor track and the effect settings) that the
//! adapter turns into a native FilmCraft project.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

pub mod camera;
pub mod cursor;
pub mod microphone;
pub mod native_video;
pub mod platform;
pub mod recorder;
pub mod render;
pub mod session;
pub mod sources;
pub mod srt;
pub mod wav;
pub mod web;

pub use camera::{CameraCapture, CameraRecorder};
pub use microphone::{MicrophoneCapture, MicrophoneRecorder};
pub use native_video::{VideoFile, VideoFileConfig, VideoFileRecorder};
pub use platform::{SystemAudioRecorder, VideoCapture, system_audio_supported};
pub use recorder::{Recorder, RecorderStatus, RecordingConfig};
pub use session::NativeSession;
pub use sources::{CaptureSource, SourceKind};
pub use srt::SubtitleCue;
pub use web::{WebRecorder, WebRecordingConfig};

#[derive(Debug, Error)]
pub enum CaptureError {
    #[error("capture source `{0}` was not found")]
    SourceNotFound(String),
    #[error("screen capture failed: {0}")]
    Backend(String),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("image error: {0}")]
    Image(#[from] image::ImageError),
    #[error("recording is already running")]
    AlreadyRecording,
    #[error("no recording is running")]
    NotRecording,
}

pub type Result<T> = std::result::Result<T, CaptureError>;

/// The visible part of a recording, in milliseconds from its start.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipTrim {
    pub start_ms: u64,
    pub end_ms: u64,
}

/// One saved frame of a recording.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapturedFrame {
    pub index: u32,
    /// Milliseconds since the recording started.
    pub t_ms: u64,
    /// File name inside the recording's `frames/` directory.
    pub file: String,
}

/// The system-audio (loopback) track captured beside the screen.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemAudioCapture {
    pub device: String,
    /// File name inside the recording directory.
    pub file: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub offset_ms: u64,
    pub duration_ms: u64,
}

/// Everything needed to reopen, preview and convert a recording.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingMeta {
    pub id: String,
    pub title: String,
    pub source: CaptureSource,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub started_at: String,
    pub duration_ms: u64,
    /// Time from the session start to the first screen frame. Side-track `offset_ms` values are
    /// relative to the session start, so this is what turns them into video-relative positions.
    #[serde(default)]
    pub video_offset_ms: u64,
    /// Screen video file (relative to the recording dir, e.g. `screen.mp4`).
    /// Native recordings keep the video and leave `frames` empty; legacy
    /// recordings have a frame sequence and no `video`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub video: Option<String>,
    pub frames: Vec<CapturedFrame>,
    pub cursor: Vec<curiorec_effects::CursorSample>,
    pub auto_zoom: curiorec_effects::AutoZoomConfig,
    pub cursor_overlay: curiorec_effects::CursorOverlayConfig,
    /// Webcam sequence captured beside the screen frames.
    #[serde(default)]
    pub camera: Option<CameraCapture>,
    /// Microphone track captured beside the screen frames.
    #[serde(default)]
    pub microphone: Option<MicrophoneCapture>,
    /// System-audio (desktop loopback) track captured beside the screen frames.
    #[serde(default)]
    pub system_audio: Option<SystemAudioCapture>,
    #[serde(default)]
    pub camera_overlay: curiorec_effects::CameraOverlayConfig,
    #[serde(default)]
    pub background: curiorec_effects::BackgroundConfig,
    /// Subtitles in recording time (milliseconds from the start).
    #[serde(default)]
    pub subtitles: Vec<SubtitleCue>,
    #[serde(default)]
    pub trim: Option<ClipTrim>,
    /// Manually edited zoom windows. `None` means "plan them from the cursor track".
    #[serde(default)]
    pub zoom_segments: Option<Vec<curiorec_effects::ZoomSegment>>,
    #[serde(default)]
    pub project_path: Option<String>,
}

impl RecordingMeta {
    /// True for recordings stored as a single video file instead of frames.
    pub fn is_video(&self) -> bool {
        self.video.is_some() && self.frames.is_empty()
    }

    /// The cover frame the UI shows in the library and the editor.
    pub fn preview_file(&self) -> Option<&str> {
        let (start, _) = self.frame_range();
        self.frames
            .get(start)
            .or_else(|| self.frames.first())
            .map(|f| f.file.as_str())
    }

    /// The recording's full duration, including any trailing frame.
    pub fn full_duration_ms(&self) -> u64 {
        self.duration_ms
            .max(self.frames.last().map(|f| f.t_ms).unwrap_or(0))
            .max(1)
    }

    /// The trimmed range, clamped so it always covers at least one millisecond.
    pub fn trim_bounds(&self) -> (u64, u64) {
        let duration = self.full_duration_ms();
        match self.trim {
            Some(trim) => {
                let start = trim.start_ms.min(duration.saturating_sub(1));
                let end = trim.end_ms.clamp(start + 1, duration);
                (start, end)
            }
            None => (0, duration),
        }
    }

    /// Start (inclusive) and end (exclusive) indexes into `frames` for the trimmed range.
    pub fn frame_range(&self) -> (usize, usize) {
        if self.frames.is_empty() {
            return (0, 0);
        }
        if self.trim.is_none() {
            return (0, self.frames.len());
        }
        let (start_ms, end_ms) = self.trim_bounds();
        let start = self.frames.partition_point(|frame| frame.t_ms < start_ms);
        let end = self.frames.partition_point(|frame| frame.t_ms <= end_ms);
        let start = start.min(self.frames.len() - 1);
        let end = end.max(start + 1).min(self.frames.len());
        (start, end)
    }
}

/// Lightweight row for the library list.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingSummary {
    pub id: String,
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub duration_ms: u64,
    pub frame_count: usize,
    pub started_at: String,
    pub project_path: Option<String>,
    pub preview_file: Option<String>,
    pub preview_path: Option<String>,
}

impl From<&RecordingMeta> for RecordingSummary {
    fn from(meta: &RecordingMeta) -> Self {
        Self {
            id: meta.id.clone(),
            title: meta.title.clone(),
            width: meta.width,
            height: meta.height,
            fps: meta.fps,
            duration_ms: meta
                .trim
                .map(|trim| trim.end_ms.saturating_sub(trim.start_ms))
                .unwrap_or(meta.duration_ms),
            frame_count: {
                let (start, end) = meta.frame_range();
                let saved = end.saturating_sub(start);
                if saved == 0 {
                    // Native recordings have no frame files; report the frame count the movie
                    // actually contains so the library does not show "0 frames".
                    ((meta.duration_ms as f64 / 1000.0) * f64::from(meta.fps.max(1))).round()
                        as usize
                } else {
                    saved
                }
            },
            started_at: meta.started_at.clone(),
            project_path: meta.project_path.clone(),
            preview_file: meta.preview_file().map(str::to_string),
            preview_path: None,
        }
    }
}

/// Read `meta.json` from a recording directory.
pub fn read_meta(dir: &std::path::Path) -> Result<RecordingMeta> {
    let bytes = std::fs::read(dir.join("meta.json"))?;
    let meta = serde_json::from_slice(&bytes)
        .map_err(|error| CaptureError::Backend(format!("invalid meta.json: {error}")))?;
    Ok(meta)
}

/// Write `meta.json` into a recording directory.
pub fn write_meta(dir: &std::path::Path, meta: &RecordingMeta) -> Result<()> {
    std::fs::create_dir_all(dir)?;
    let bytes = serde_json::to_vec_pretty(meta)
        .map_err(|error| CaptureError::Backend(format!("cannot serialize meta.json: {error}")))?;
    std::fs::write(dir.join("meta.json"), bytes)?;
    Ok(())
}

pub fn frame_path(dir: &std::path::Path, file: &str) -> PathBuf {
    dir.join("frames").join(file)
}

/// A clean directory under the workspace `target/` for tests and examples.
///
/// `std::env::temp_dir()` is not reliably writable inside the harness sandbox, and the workspace is
/// always writable, so fixtures live next to the build output instead.
#[cfg_attr(not(test), allow(dead_code))]
pub fn scratch_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../target/test-tmp")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create the scratch directory");
    dir
}

/// Every finished recording under `root`, newest first. Directories without a readable
/// `meta.json` (an interrupted session) are skipped.
pub fn list_recordings(root: &std::path::Path) -> Result<Vec<RecordingSummary>> {
    if !root.exists() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for entry in std::fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        if let Ok(meta) = read_meta(&entry.path()) {
            let mut summary = RecordingSummary::from(&meta);
            summary.preview_path = meta.preview_file().map(|file| {
                frame_path(&entry.path(), file)
                    .to_string_lossy()
                    .to_string()
            });
            if summary.preview_path.is_none() {
                // Video recordings keep a poster next to the movie instead of frames.
                let poster = entry.path().join("preview.jpg");
                if poster.exists() {
                    summary.preview_path = Some(poster.to_string_lossy().to_string());
                }
            }
            if summary.project_path.is_none() {
                let project = entry.path().join(format!("CurioRec-{}.fcproj", meta.id));
                if project.exists() {
                    summary.project_path = Some(project.to_string_lossy().to_string());
                }
            }
            out.push(summary);
        }
    }
    out.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    Ok(out)
}
