//! WebView2 recording path.
//!
//! The frontend captures the screen with `getDisplayMedia()` and records it with
//! `MediaRecorder`, then streams WebM chunks here. The native workers still own the cursor,
//! webcam and microphone tracks so the existing editor metadata keeps working. When the
//! recording stops we ask ffmpeg for a constant-rate JPEG sequence and a duration-corrected
//! WebM, which lets the frame-based editor open the result unchanged.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Instant;

use curiorec_effects::{AutoZoomConfig, CursorOverlayConfig, CursorSample};

use crate::camera::{CameraCapture, CameraRecorder};
use crate::cursor::{self, PointerBounds};
use crate::microphone::{MicrophoneCapture, MicrophoneRecorder};
use crate::recorder::{RecorderStatus, output_size};
use crate::sources::CaptureSource;
use crate::{CaptureError, CapturedFrame, RecordingMeta, Result};

const MAX_FRAMES: usize = 2_000_000;

#[derive(Clone, Debug)]
pub struct WebRecordingConfig {
    pub source: CaptureSource,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub output_dir: PathBuf,
    pub capture_cursor: bool,
    pub auto_zoom: AutoZoomConfig,
    pub cursor_overlay: CursorOverlayConfig,
    pub camera: Option<String>,
    pub microphone: Option<String>,
}

impl WebRecordingConfig {
    pub fn new(
        source: CaptureSource,
        width: u32,
        height: u32,
        output_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            source,
            width,
            height,
            fps: 30,
            output_dir: output_dir.into(),
            capture_cursor: true,
            auto_zoom: AutoZoomConfig::default(),
            cursor_overlay: CursorOverlayConfig::default(),
            camera: None,
            microphone: None,
        }
    }
}

struct Shared {
    cursor: Vec<CursorSample>,
    error: Option<String>,
}

pub struct WebRecorder {
    id: String,
    title: String,
    source: CaptureSource,
    width: u32,
    height: u32,
    fps: u32,
    started_at: String,
    started: Instant,
    dir: PathBuf,
    file: File,
    bytes: u64,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    cursor_thread: Option<JoinHandle<()>>,
    camera: Option<CameraRecorder>,
    microphone: Option<MicrophoneRecorder>,
    camera_capture: Option<CameraCapture>,
    microphone_capture: Option<MicrophoneCapture>,
    auto_zoom: AutoZoomConfig,
    cursor_overlay: CursorOverlayConfig,
    /// Milliseconds between the native workers starting and MediaRecorder actually starting.
    video_offset_ms: u64,
}

impl WebRecorder {
    pub fn start(config: WebRecordingConfig) -> Result<Self> {
        let (width, height) = output_size(config.width, config.height, 1_920);
        if width == 0 || height == 0 {
            return Err(CaptureError::Backend(
                "the captured video has no usable dimensions".into(),
            ));
        }
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let title = format!(
            "Recording {}",
            chrono::Local::now().format("%Y-%m-%d %H:%M")
        );
        let dir = config.output_dir.join(&id);
        std::fs::create_dir_all(dir.join("frames"))?;
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(dir.join("screen.webm"))?;

        let shared = Arc::new(Mutex::new(Shared {
            cursor: Vec::new(),
            error: None,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let started = Instant::now();

        let cursor_thread = if config.capture_cursor {
            let bounds = PointerBounds::new(
                config.source.x,
                config.source.y,
                config.source.width,
                config.source.height,
            );
            let shared = shared.clone();
            Some(cursor::spawn_sampler(bounds, stop.clone(), move |sample| {
                shared
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .cursor
                    .push(sample);
            }))
        } else {
            None
        };

        let camera = match config
            .camera
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            Some(device) => match CameraRecorder::start(device, &dir, started) {
                Ok(camera) => Some(camera),
                Err(error) => {
                    stop.store(true, Ordering::Relaxed);
                    if let Some(handle) = cursor_thread {
                        let _ = handle.join();
                    }
                    drop(file);
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(error);
                }
            },
            None => None,
        };

        let microphone = match config
            .microphone
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            Some(device) => match MicrophoneRecorder::start(device, &dir, started) {
                Ok(microphone) => Some(microphone),
                Err(error) => {
                    if let Some(camera) = camera {
                        drop(CameraRecorder::stop(camera));
                    }
                    stop.store(true, Ordering::Relaxed);
                    if let Some(handle) = cursor_thread {
                        let _ = handle.join();
                    }
                    drop(file);
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(error);
                }
            },
            None => None,
        };

        Ok(Self {
            id,
            title,
            source: config.source,
            width,
            height,
            fps: config.fps.clamp(1, 120),
            started_at: chrono::Utc::now().to_rfc3339(),
            started,
            dir,
            file,
            bytes: 0,
            shared,
            stop,
            cursor_thread,
            camera,
            microphone,
            camera_capture: None,
            microphone_capture: None,
            auto_zoom: config.auto_zoom,
            cursor_overlay: config.cursor_overlay,
            video_offset_ms: 0,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn output_dir(&self) -> &Path {
        &self.dir
    }

    pub fn append(&mut self, chunk: &[u8]) -> Result<()> {
        if chunk.is_empty() {
            return Ok(());
        }
        self.file.write_all(chunk)?;
        self.bytes = self.bytes.saturating_add(chunk.len() as u64);
        Ok(())
    }

    /// Align the cursor/camera/microphone clocks with the moment MediaRecorder actually started.
    pub fn set_video_offset(&mut self, offset_ms: u64) {
        self.video_offset_ms = offset_ms;
    }

    pub fn status(&self) -> RecorderStatus {
        let elapsed_ms = self
            .started
            .elapsed()
            .as_millis()
            .saturating_sub(u128::from(self.video_offset_ms)) as u64;
        let shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        RecorderStatus {
            recording: true,
            elapsed_ms,
            frame_count: ((elapsed_ms as f64 * f64::from(self.fps)) / 1000.0) as usize,
            cursor_samples: shared.cursor.len(),
            preview_path: None,
            error: shared.error.clone(),
        }
    }

    pub fn stop(mut self) -> Result<RecordingMeta> {
        self.shutdown_workers();
        let shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(error) = shared.error.clone() {
            return Err(CaptureError::Backend(error));
        }
        let mut cursor = shared.cursor.clone();
        drop(shared);
        if self.video_offset_ms > 0 {
            for sample in &mut cursor {
                sample.t_ms = sample.t_ms.saturating_sub(self.video_offset_ms);
            }
        }

        if self.bytes == 0 {
            return Err(CaptureError::Backend(
                "the browser recorded no video data".into(),
            ));
        }
        let _ = self.file.flush();
        drop(self.file);

        // MediaRecorder writes a live WebM without duration or cues. A stream copy makes the
        // file seekable; if the muxer refuses we keep the original, which still plays.
        let _ = remux_webm(&self.dir);

        let frame_count = extract_frames(&self.dir, self.fps, self.width, self.height)?;
        if frame_count == 0 {
            return Err(CaptureError::Backend(
                "ffmpeg could not extract frames from the recording".into(),
            ));
        }
        let frames = collect_frames(&self.dir, self.fps);
        if frames.is_empty() {
            return Err(CaptureError::Backend(
                "the extracted frame sequence is empty".into(),
            ));
        }
        let duration_ms = ((frames.len() as f64 * 1000.0) / f64::from(self.fps))
            .round()
            .max(1.0) as u64;

        Ok(RecordingMeta {
            id: self.id.clone(),
            title: self.title.clone(),
            source: self.source.clone(),
            width: self.width,
            height: self.height,
            fps: self.fps,
            started_at: self.started_at.clone(),
            duration_ms,
            video_offset_ms: 0,
            video: None,
            frames,
            cursor,
            auto_zoom: self.auto_zoom,
            cursor_overlay: self.cursor_overlay,
            camera: self.camera_capture.take().map(|mut capture| {
                capture.offset_ms = capture.offset_ms.saturating_sub(self.video_offset_ms);
                capture
            }),
            microphone: self.microphone_capture.take().map(|mut capture| {
                capture.offset_ms = capture.offset_ms.saturating_sub(self.video_offset_ms);
                capture
            }),
            system_audio: None,
            camera_overlay: curiorec_effects::CameraOverlayConfig::default(),
            background: curiorec_effects::BackgroundConfig::default(),
            subtitles: Vec::new(),
            trim: None,
            zoom_segments: None,
            project_path: None,
        })
    }

    pub fn abort(mut self) {
        self.shutdown_workers();
        drop(self.file);
        let _ = std::fs::remove_dir_all(&self.dir);
    }

    fn shutdown_workers(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.cursor_thread.take() {
            let _ = handle.join();
        }
        self.camera_capture = self.camera.take().and_then(CameraRecorder::stop);
        self.microphone_capture = self.microphone.take().and_then(MicrophoneRecorder::stop);
    }
}

// `stop` needs the finalized device metadata after the workers are joined.

fn remux_webm(dir: &Path) -> bool {
    let input = dir.join("screen.webm");
    let temp = dir.join("screen.remux.webm");
    let _ = std::fs::remove_file(&temp);
    let status = ffmpeg()
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(&input)
        .args(["-c", "copy"])
        .arg(&temp)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if matches!(status, Ok(status) if status.success()) && temp.exists() {
        let copied = std::fs::copy(&temp, &input).is_ok();
        let _ = std::fs::remove_file(&temp);
        copied
    } else {
        let _ = std::fs::remove_file(&temp);
        false
    }
}

fn extract_frames(dir: &Path, fps: u32, width: u32, height: u32) -> Result<usize> {
    let frames_dir = dir.join("frames");
    std::fs::create_dir_all(&frames_dir)?;
    for entry in std::fs::read_dir(&frames_dir)?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("frame_") && name.ends_with(".jpg") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let pattern = frames_dir.join("frame_%06d.jpg");
    let filter = format!("fps={},scale={width}:{height}", fps.max(1));
    let output = ffmpeg()
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(dir.join("screen.webm"))
        .args(["-vf", &filter, "-q:v", "4", "-start_number", "0"])
        .arg(&pattern)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                CaptureError::Backend(
                    "ffmpeg was not found in PATH; install ffmpeg to finish a WebM recording"
                        .into(),
                )
            } else {
                CaptureError::Io(error)
            }
        })?;
    if !output.success() {
        return Err(CaptureError::Backend(
            "ffmpeg could not extract frames from the WebM recording".into(),
        ));
    }
    Ok(collect_frames(dir, fps).len())
}

fn collect_frames(dir: &Path, fps: u32) -> Vec<CapturedFrame> {
    let frames_dir = dir.join("frames");
    let Ok(entries) = std::fs::read_dir(&frames_dir) else {
        return Vec::new();
    };
    let mut frames: Vec<CapturedFrame> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            let number = name
                .strip_prefix("frame_")?
                .strip_suffix(".jpg")?
                .parse::<u32>()
                .ok()?;
            Some(CapturedFrame {
                index: number,
                t_ms: ((f64::from(number) * 1000.0) / f64::from(fps.max(1))).round() as u64,
                file: name,
            })
        })
        .collect();
    frames.sort_by_key(|frame| frame.index);
    frames.truncate(MAX_FRAMES);
    frames
}

fn ffmpeg() -> Command {
    let mut command = Command::new("ffmpeg");
    hide_console(&mut command);
    command
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_command: &mut Command) {}
