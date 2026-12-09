//! A native recording session: one MP4 for the screen plus the cursor track,
//! webcam and microphone that the editor needs.
//!
//! This replaces the frame-sequence `Recorder` for new recordings. The screen
//! is captured from the exact monitor the user picked (no system picker) and
//! encoded straight to H.264; `frames` stays empty in `meta.json`.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Instant,
};

use curiorec_effects::{AutoZoomConfig, CursorOverlayConfig, CursorSample};

use crate::{
    RecordingMeta, Result,
    camera::CameraRecorder,
    cursor::{self, PointerBounds},
    microphone::MicrophoneRecorder,
    native_video::{VideoFileConfig, VideoFileRecorder, write_poster},
    platform::SystemAudioRecorder,
    recorder::{RecorderStatus, RecordingConfig},
    sources::{CaptureSource, resolve_source},
    write_meta,
};

pub struct NativeSession {
    id: String,
    title: String,
    source: CaptureSource,
    dir: PathBuf,
    started_at: String,
    fps: u32,
    /// Milliseconds from the session start to the first screen frame.
    video_offset_ms: u64,
    video: VideoFileRecorder,
    cursor_samples: Arc<Mutex<Vec<CursorSample>>>,
    stop: Arc<AtomicBool>,
    cursor_thread: Option<JoinHandle<()>>,
    camera: Option<CameraRecorder>,
    microphone: Option<MicrophoneRecorder>,
    system_audio: Option<SystemAudioRecorder>,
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

        // Side tracks start first because opening a device or an audio stream is the slow part.
        // The screen is started last: its first frame is the movie's t=0, and `video_offset_ms`
        // records how long after the session start that was, so audio that began earlier is trimmed
        // rather than played early.
        let session_started = Instant::now();
        let mut pending = Pending::new(&dir);

        if let Some(device) = device_name(config.camera.as_deref()) {
            pending.camera = Some(CameraRecorder::start(device, &dir, session_started)?);
        }
        if let Some(device) = device_name(config.microphone.as_deref()) {
            pending.microphone = Some(MicrophoneRecorder::start(device, &dir, session_started)?);
        }
        if config.system_audio {
            pending.system_audio = Some(SystemAudioRecorder::start(&dir, session_started)?);
        }

        pending.video = Some(VideoFileRecorder::start(VideoFileConfig {
            source_id: config.source_id.clone(),
            output_path: dir.join("screen.mp4"),
            fps,
            max_width: config.max_width,
            encoder: encoder_name(),
        })?);
        let video_offset_ms = session_started.elapsed().as_millis() as u64;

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

        let (camera, microphone, system_audio, video) = pending.disarm();
        Ok(Self {
            id,
            title,
            source,
            dir,
            started_at: chrono::Utc::now().to_rfc3339(),
            fps,
            video,
            video_offset_ms,
            cursor_samples,
            stop,
            cursor_thread,
            camera,
            microphone,
            system_audio,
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
        let system_audio = self.system_audio.take().and_then(SystemAudioRecorder::stop);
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
            video_offset_ms: self.video_offset_ms,
            video: Some("screen.mp4".into()),
            frames: Vec::new(),
            cursor,
            auto_zoom: self.auto_zoom,
            cursor_overlay: self.cursor_overlay,
            camera,
            microphone,
            system_audio,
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
        if let Some(system_audio) = self.system_audio.take() {
            system_audio.abort();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn device_name(name: Option<&str>) -> Option<&str> {
    name.map(str::trim).filter(|name| !name.is_empty())
}

/// Side tracks opened before the screen: if startup fails, dropping this removes the partial
/// recording instead of leaving a half-built directory behind.
struct Pending {
    dir: PathBuf,
    camera: Option<CameraRecorder>,
    microphone: Option<MicrophoneRecorder>,
    system_audio: Option<SystemAudioRecorder>,
    video: Option<VideoFileRecorder>,
}

impl Pending {
    fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            camera: None,
            microphone: None,
            system_audio: None,
            video: None,
        }
    }

    fn disarm(
        mut self,
    ) -> (
        Option<CameraRecorder>,
        Option<MicrophoneRecorder>,
        Option<SystemAudioRecorder>,
        VideoFileRecorder,
    ) {
        let video = self.video.take().expect("the screen recorder was started");
        let parts = (
            self.camera.take(),
            self.microphone.take(),
            self.system_audio.take(),
            video,
        );
        std::mem::forget(self);
        parts
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(video) = self.video.take() {
            video.abort();
        }
        if let Some(system_audio) = self.system_audio.take() {
            system_audio.abort();
        }
        if let Some(microphone) = self.microphone.take() {
            let _ = MicrophoneRecorder::stop(microphone);
        }
        if let Some(camera) = self.camera.take() {
            let _ = CameraRecorder::stop(camera);
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// `CURIOREC_ENCODER` overrides the ffmpeg video encoder (`h264_nvenc`,
/// `h264_amf`, `h264_qsv`, …); `libx264` always works.
fn encoder_name() -> String {
    std::env::var("CURIOREC_ENCODER")
        .ok()
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "libx264".into())
}
