//! A native recording session: one MP4 for the screen plus the cursor track,
//! webcam and microphone that the editor needs.
//!
//! This replaces the frame-sequence `Recorder` for new recordings. The screen
//! is captured from the exact monitor the user picked (no system picker) and
//! encoded straight to H.264; `frames` stays empty in `meta.json`.

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::Instant,
};

use curiorec_effects::{AutoZoomConfig, CursorOverlayConfig, CursorSample};

use crate::{
    camera::CameraRecorder,
    cursor::{self, PointerBounds},
    microphone::MicrophoneRecorder,
    native_video::{write_poster, VideoFileConfig, VideoFileRecorder},
    recorder::{RecorderStatus, RecordingConfig},
    sources::{resolve_source, CaptureSource},
    write_meta, RecordingMeta, Result,
};

pub struct NativeSession {
    id: String,
    title: String,
    source: CaptureSource,
    dir: PathBuf,
    started_at: String,
    fps: u32,
    video: VideoFileRecorder,
    cursor_samples: Arc<Mutex<Vec<CursorSample>>>,
    stop: Arc<AtomicBool>,
    cursor_thread: Option<JoinHandle<()>>,
    camera: Option<CameraRecorder>,
    microphone: Option<MicrophoneRecorder>,
    auto_zoom: AutoZoomConfig,
    cursor_overlay: CursorOverlayConfig,
}

impl NativeSession {
    pub fn start(config: RecordingConfig) -> Result<Self> {
        let fps = config.fps.clamp(1, 60);
        let (_, source) = resolve_source(&config.source_id)?;
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let title = format!(
            "Recording {}",
            chrono::Local::now().format("%Y-%m-%d %H:%M")
        );
        let dir = config.output_dir.join(&id);
        std::fs::create_dir_all(&dir)?;
        let started = Instant::now();

        let video = VideoFileRecorder::start(VideoFileConfig {
            source_id: config.source_id.clone(),
            output_path: dir.join("screen.mp4"),
            fps,
            max_width: config.max_width,
            encoder: encoder_name(),
        })?;

        let stop = Arc::new(AtomicBool::new(false));
        let cursor_samples = Arc::new(Mutex::new(Vec::new()));
        let cursor_thread = if config.capture_cursor {
            let bounds = PointerBounds::new(source.x, source.y, source.width, source.height);
            let samples = cursor_samples.clone();
            Some(cursor::spawn_sampler(bounds, stop.clone(), move |sample| {
                samples
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(sample);
            }))
        } else {
            None
        };

        let camera = match device_name(config.camera.as_deref()) {
            Some(device) => match CameraRecorder::start(device, &dir, started) {
                Ok(camera) => Some(camera),
                Err(error) => {
                    stop.store(true, Ordering::Relaxed);
                    if let Some(handle) = cursor_thread {
                        let _ = handle.join();
                    }
                    video.abort();
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(error);
                }
            },
            None => None,
        };

        let microphone = match device_name(config.microphone.as_deref()) {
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
                    video.abort();
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(error);
                }
            },
            None => None,
        };

        Ok(Self {
            id,
            title,
            source,
            dir,
            started_at: chrono::Utc::now().to_rfc3339(),
            fps,
            video,
            cursor_samples,
            stop,
            cursor_thread,
            camera,
            microphone,
            auto_zoom: config.auto_zoom,
            cursor_overlay: config.cursor_overlay,
        })
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn output_dir(&self) -> &Path {
        &self.dir
    }

    pub fn status(&self) -> RecorderStatus {
        let mut status = self.video.status();
        status.cursor_samples = self
            .cursor_samples
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .len();
        status
    }

    pub fn stop(mut self) -> Result<RecordingMeta> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.cursor_thread.take() {
            let _ = handle.join();
        }
        let file = self.video.stop()?;
        let camera = self.camera.take().and_then(CameraRecorder::stop);
        let microphone = self.microphone.take().and_then(MicrophoneRecorder::stop);
        let cursor = self
            .cursor_samples
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let meta = RecordingMeta {
            id: self.id.clone(),
            title: self.title.clone(),
            source: self.source.clone(),
            width: file.width,
            height: file.height,
            fps: self.fps,
            started_at: self.started_at.clone(),
            duration_ms: file.duration_ms,
            video: Some("screen.mp4".into()),
            frames: Vec::new(),
            cursor,
            auto_zoom: self.auto_zoom.clone(),
            cursor_overlay: self.cursor_overlay.clone(),
            camera,
            microphone,
            camera_overlay: curiorec_effects::CameraOverlayConfig::default(),
            background: curiorec_effects::BackgroundConfig::default(),
            subtitles: Vec::new(),
            trim: None,
            zoom_segments: None,
            project_path: None,
        };
        write_meta(&self.dir, &meta)?;
        let _ = write_poster(&self.dir.join("screen.mp4"));
        // The rotating live-preview stills are not part of the result.
        for seq in 0..6 {
            let _ = std::fs::remove_file(self.dir.join(format!("preview_{seq}.jpg")));
        }
        Ok(meta)
    }

    pub fn abort(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.cursor_thread.take() {
            let _ = handle.join();
        }
        self.video.abort();
        if let Some(camera) = self.camera.take() {
            drop(CameraRecorder::stop(camera));
        }
        if let Some(microphone) = self.microphone.take() {
            drop(MicrophoneRecorder::stop(microphone));
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn device_name(name: Option<&str>) -> Option<&str> {
    name.map(str::trim).filter(|name| !name.is_empty())
}

/// `CURIOREC_ENCODER` overrides the ffmpeg video encoder (`h264_nvenc`,
/// `h264_amf`, `h264_qsv`, …); `libx264` always works.
fn encoder_name() -> String {
    std::env::var("CURIOREC_ENCODER")
        .ok()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "libx264".into())
}
