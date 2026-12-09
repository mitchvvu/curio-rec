//! The recording worker: captures frames, saves JPEGs, samples the cursor and writes metadata.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use image::RgbaImage;
use serde::Serialize;
use xcap::{Frame, VideoRecorder, VideoRecorderOptions};

use curiorec_effects::{AutoZoomConfig, CursorOverlayConfig, CursorSample};

use crate::camera::CameraRecorder;
use crate::cursor::{self, PointerBounds};
use crate::microphone::MicrophoneRecorder;
use crate::sources::{CaptureSource, SourceHandle, encode_jpeg_base64, resolve_source};
use crate::{CaptureError, CapturedFrame, RecordingMeta, Result, frame_path, write_meta};

#[derive(Clone, Debug)]
pub struct RecordingConfig {
    pub source_id: String,
    pub fps: u32,
    pub output_dir: PathBuf,
    pub jpeg_quality: u8,
    pub capture_cursor: bool,
    pub auto_zoom: AutoZoomConfig,
    pub cursor_overlay: CursorOverlayConfig,
    /// Frames wider than this are scaled down before JPEG encoding. Screen recordings stay sharp
    /// at 1440p while a 4K desktop does not spend a second per frame in the encoder.
    pub max_width: u32,
    /// DirectShow camera name; `None` records the screen only.
    pub camera: Option<String>,
    /// DirectShow microphone name; `None` records without a microphone track.
    pub microphone: Option<String>,
    /// Record what the machine plays (WASAPI loopback on Windows, ScreenCaptureKit audio on macOS).
    pub system_audio: bool,
}

impl RecordingConfig {
    pub fn new(source_id: impl Into<String>, output_dir: impl Into<PathBuf>) -> Self {
        Self {
            source_id: source_id.into(),
            fps: 30,
            output_dir: output_dir.into(),
            jpeg_quality: 80,
            capture_cursor: true,
            auto_zoom: AutoZoomConfig::default(),
            cursor_overlay: CursorOverlayConfig::default(),
            max_width: 1_920,
            camera: None,
            microphone: None,
            system_audio: false,
        }
    }
}

pub(crate) fn output_size(width: u32, height: u32, max_width: u32) -> (u32, u32) {
    let max_width = max_width.max(320);
    if width <= max_width {
        return (width.max(1), height.max(1));
    }
    let scale = f64::from(max_width) / f64::from(width.max(1));
    (
        max_width,
        ((f64::from(height) * scale).round() as u32).max(1),
    )
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecorderStatus {
    pub recording: bool,
    pub elapsed_ms: u64,
    pub frame_count: usize,
    pub cursor_samples: usize,
    pub preview_path: Option<String>,
    pub error: Option<String>,
}

struct Shared {
    running: bool,
    started: Instant,
    frames: Vec<CapturedFrame>,
    cursor: Vec<CursorSample>,
    preview_path: Option<PathBuf>,
    error: Option<String>,
}

pub struct Recorder {
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    capture_thread: Option<JoinHandle<()>>,
    cursor_thread: Option<JoinHandle<()>>,
    camera: Option<CameraRecorder>,
    microphone: Option<MicrophoneRecorder>,
    config: RecordingConfig,
    source: CaptureSource,
    output: (u32, u32),
    dir: PathBuf,
    id: String,
    title: String,
    started_at: String,
}

impl Recorder {
    pub fn start(config: RecordingConfig) -> Result<Self> {
        let (_, source) = resolve_source(&config.source_id)?;
        let (output_width, output_height) =
            output_size(source.width, source.height, config.max_width);
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        let title = format!(
            "Recording {}",
            chrono::Local::now().format("%Y-%m-%d %H:%M")
        );
        let dir = config.output_dir.join(&id);
        std::fs::create_dir_all(dir.join("frames"))?;

        let shared = Arc::new(Mutex::new(Shared {
            running: true,
            started: Instant::now(),
            frames: Vec::new(),
            cursor: Vec::new(),
            preview_path: None,
            error: None,
        }));
        let stop = Arc::new(AtomicBool::new(false));

        let mut capture_thread = Some(spawn_capture(
            config.source_id.clone(),
            config.fps.clamp(1, 120),
            config.jpeg_quality.clamp(30, 100),
            output_width,
            output_height,
            dir.clone(),
            shared.clone(),
            stop.clone(),
        ));

        let mut cursor_thread = if config.capture_cursor {
            let bounds = PointerBounds::new(source.x, source.y, source.width, source.height);
            Some(spawn_cursor(bounds, shared.clone(), stop.clone()))
        } else {
            None
        };

        let camera = match config
            .camera
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            Some(device) => {
                let started = shared.lock().unwrap_or_else(|e| e.into_inner()).started;
                match CameraRecorder::start(device, &dir, started) {
                    Ok(camera) => Some(camera),
                    Err(error) => {
                        stop.store(true, Ordering::Relaxed);
                        if let Some(handle) = cursor_thread.take() {
                            let _ = handle.join();
                        }
                        if let Some(handle) = capture_thread.take() {
                            let _ = handle.join();
                        }
                        let _ = std::fs::remove_dir_all(&dir);
                        return Err(error);
                    }
                }
            }
            None => None,
        };

        let microphone = match config
            .microphone
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            Some(device) => {
                let started = shared.lock().unwrap_or_else(|e| e.into_inner()).started;
                match MicrophoneRecorder::start(device, &dir, started) {
                    Ok(microphone) => Some(microphone),
                    Err(error) => {
                        if let Some(camera) = camera {
                            drop(CameraRecorder::stop(camera));
                        }
                        stop.store(true, Ordering::Relaxed);
                        if let Some(handle) = cursor_thread.take() {
                            let _ = handle.join();
                        }
                        if let Some(handle) = capture_thread.take() {
                            let _ = handle.join();
                        }
                        let _ = std::fs::remove_dir_all(&dir);
                        return Err(error);
                    }
                }
            }
            None => None,
        };

        Ok(Self {
            shared,
            stop,
            capture_thread,
            cursor_thread,
            camera,
            microphone,
            config,
            source,
            output: (output_width, output_height),
            dir,
            id,
            title,
            started_at: chrono::Utc::now().to_rfc3339(),
        })
    }

    pub fn status(&self) -> RecorderStatus {
        let shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        RecorderStatus {
            recording: shared.running,
            elapsed_ms: shared.started.elapsed().as_millis() as u64,
            frame_count: shared.frames.len(),
            cursor_samples: shared.cursor.len(),
            preview_path: shared
                .preview_path
                .as_ref()
                .map(|p| p.to_string_lossy().to_string()),
            error: shared.error.clone(),
        }
    }

    pub fn output_dir(&self) -> &Path {
        &self.dir
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    /// Stop the workers and persist `meta.json`; returns the finished recording.
    pub fn stop(mut self) -> Result<RecordingMeta> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.capture_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.cursor_thread.take() {
            let _ = handle.join();
        }
        let camera = self.camera.take().and_then(CameraRecorder::stop);
        let microphone = self.microphone.take().and_then(MicrophoneRecorder::stop);

        let shared = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(error) = shared.error.clone() {
            return Err(CaptureError::Backend(error));
        }
        let duration_ms = shared.frames.last().map(|f| f.t_ms).unwrap_or_default();
        let meta = RecordingMeta {
            id: self.id.clone(),
            title: self.title.clone(),
            source: self.source.clone(),
            width: self.output.0,
            height: self.output.1,
            fps: self.config.fps,
            started_at: self.started_at.clone(),
            duration_ms,
            video_offset_ms: 0,
            video: None,
            frames: shared.frames.clone(),
            cursor: shared.cursor.clone(),
            auto_zoom: self.config.auto_zoom,
            cursor_overlay: self.config.cursor_overlay,
            camera,
            microphone,
            system_audio: None,
            camera_overlay: curiorec_effects::CameraOverlayConfig::default(),
            background: curiorec_effects::BackgroundConfig::default(),
            subtitles: Vec::new(),
            trim: None,
            zoom_segments: None,
            project_path: None,
        };
        drop(shared);
        write_meta(&self.dir, &meta)?;
        Ok(meta)
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(camera) = self.camera.take() {
            drop(CameraRecorder::stop(camera));
        }
        if let Some(microphone) = self.microphone.take() {
            drop(MicrophoneRecorder::stop(microphone));
        }
        if let Some(handle) = self.capture_thread.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.cursor_thread.take() {
            let _ = handle.join();
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "legacy JPEG-frame recorder; each argument is a distinct capture setting"
)]
fn spawn_capture(
    source_id: String,
    fps: u32,
    quality: u8,
    output_width: u32,
    output_height: u32,
    dir: PathBuf,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        // xcap handles are not Send on every platform (Windows keeps an HMONITOR), so the
        // handle is created inside the worker thread.
        let handle = match resolve_source(&source_id) {
            Ok((handle, _)) => handle,
            Err(error) => {
                set_error(&shared, error.to_string());
                return;
            }
        };

        // Monitors use the platform's frame stream (DXGI Desktop Duplication on Windows, WGC on
        // macOS, PipeWire on Linux): the alternative, polling a full-resolution screenshot, costs
        // hundreds of milliseconds per frame. Windows keep the polling path until their own
        // streaming backend lands.
        let streamed = match &handle {
            SourceHandle::Monitor(monitor) => run_monitor_stream(
                monitor.clone(),
                fps,
                quality,
                output_width,
                output_height,
                &dir,
                &shared,
                &stop,
            ),
            SourceHandle::Window(_) => false,
        };

        if !streamed {
            poll_capture(
                handle,
                fps,
                quality,
                output_width,
                output_height,
                &dir,
                &shared,
                &stop,
            );
        }

        let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
        state.running = false;
    })
}

fn set_error(shared: &Arc<Mutex<Shared>>, message: String) {
    let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
    state.error = Some(message);
}

/// Writes a constant-rate JPEG sequence even when the capture pipeline is slower than the
/// requested frame rate: missed slots repeat the previous frame, so the project's duration stays
/// true to the wall clock instead of playing back too fast.
struct FrameWriter {
    next_slot: u32,
    interval_ms: f64,
    dir: PathBuf,
    quality: u8,
    output_width: u32,
    output_height: u32,
    shared: Arc<Mutex<Shared>>,
    last_preview: Instant,
    last_file: Option<String>,
    preview_seq: u32,
}

impl FrameWriter {
    fn new(
        dir: &Path,
        quality: u8,
        output_width: u32,
        output_height: u32,
        shared: &Arc<Mutex<Shared>>,
        fps: u32,
    ) -> Self {
        Self {
            next_slot: 0,
            interval_ms: 1000.0 / f64::from(fps.max(1)),
            dir: dir.to_path_buf(),
            quality,
            output_width,
            output_height,
            shared: shared.clone(),
            last_preview: Instant::now(),
            last_file: None,
            preview_seq: 0,
        }
    }

    fn slot_time(&self, slot: u32) -> u64 {
        (f64::from(slot) * self.interval_ms).round() as u64
    }

    fn push(&mut self, image: &RgbaImage, t_ms: u64) -> Result<()> {
        // A stalled backend can report a huge gap; never spend seconds writing filler files.
        let target = ((t_ms as f64 / self.interval_ms).floor() as u32)
            .min(self.next_slot.saturating_add(1_800));
        if self.next_slot == 0 {
            // The first frame fills the opening gap with itself.
            self.write_slot(0, image)?;
            while self.next_slot <= target {
                let slot = self.next_slot;
                self.copy_slot(slot)?;
            }
            return Ok(());
        }

        while self.next_slot < target {
            let slot = self.next_slot;
            self.copy_slot(slot)?;
        }
        self.write_slot(self.next_slot, image)
    }

    fn write_slot(&mut self, slot: u32, image: &RgbaImage) -> Result<()> {
        let file = format!("frame_{slot:06}.jpg");
        save_jpeg(
            image,
            &self.dir.join("frames").join(&file),
            self.quality,
            self.output_width,
            self.output_height,
        )?;
        let should_preview = slot == 0 || self.last_preview.elapsed() >= Duration::from_secs(1);
        // A new file name each second defeats the webview's image cache; writing it before
        // publishing the path avoids exposing a half-written JPEG to the live preview.
        let preview_path = if should_preview {
            let path = self
                .dir
                .join(format!("preview_{}.jpg", self.preview_seq % 6));
            write_preview(image, &path);
            self.preview_seq = self.preview_seq.wrapping_add(1);
            Some(path)
        } else {
            None
        };
        {
            let mut state = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            state.frames.push(CapturedFrame {
                index: slot,
                t_ms: self.slot_time(slot),
                file: file.clone(),
            });
            if let Some(path) = preview_path {
                state.preview_path = Some(path);
            }
        }
        if should_preview {
            self.last_preview = Instant::now();
        }
        self.last_file = Some(file);
        self.next_slot = slot + 1;
        Ok(())
    }

    fn copy_slot(&mut self, slot: u32) -> Result<()> {
        let Some(previous) = self.last_file.clone() else {
            return Ok(());
        };
        let file = format!("frame_{slot:06}.jpg");
        std::fs::copy(
            self.dir.join("frames").join(&previous),
            self.dir.join("frames").join(&file),
        )?;
        {
            let mut state = self.shared.lock().unwrap_or_else(|e| e.into_inner());
            state.frames.push(CapturedFrame {
                index: slot,
                t_ms: self.slot_time(slot),
                file: file.clone(),
            });
        }
        self.last_file = Some(file);
        self.next_slot = slot + 1;
        Ok(())
    }

    /// Fill the tail up to the stop time with the last frame.
    fn pad_to(&mut self, t_ms: u64) -> Result<()> {
        if self.last_file.is_none() {
            return Ok(());
        }
        let last_slot = (t_ms as f64 / self.interval_ms).floor() as u32;
        while self.next_slot <= last_slot && self.next_slot < 2_000_000 {
            let slot = self.next_slot;
            self.copy_slot(slot)?;
        }
        Ok(())
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "legacy JPEG-frame recorder; each argument is a distinct capture setting"
)]
fn run_monitor_stream(
    monitor: xcap::Monitor,
    fps: u32,
    quality: u8,
    output_width: u32,
    output_height: u32,
    dir: &Path,
    shared: &Arc<Mutex<Shared>>,
    stop: &Arc<AtomicBool>,
) -> bool {
    let options = VideoRecorderOptions::default()
        .fps(fps.clamp(1, 60))
        .captures_cursor(false);
    let (recorder, receiver): (VideoRecorder, Receiver<Frame>) =
        match monitor.video_recorder_with_options(options) {
            Ok(pair) => pair,
            Err(_) => return false,
        };
    if recorder.start().is_err() {
        return false;
    }

    let started = Instant::now();
    let mut writer = FrameWriter::new(dir, quality, output_width, output_height, shared, fps);
    let mut failed = false;
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        match receiver.recv_timeout(Duration::from_millis(250)) {
            Ok(frame) => {
                let Some(image) = RgbaImage::from_raw(frame.width, frame.height, frame.raw) else {
                    set_error(
                        shared,
                        "the capture backend delivered a malformed frame".into(),
                    );
                    failed = true;
                    break;
                };
                let t_ms = frame.timestamp.as_millis() as u64;
                if let Err(error) = writer.push(&image, t_ms) {
                    set_error(shared, error.to_string());
                    failed = true;
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    if !failed {
        let _ = writer.pad_to(started.elapsed().as_millis() as u64);
    }
    let _ = recorder.stop();
    true
}

#[allow(
    clippy::too_many_arguments,
    reason = "legacy JPEG-frame recorder; each argument is a distinct capture setting"
)]
fn poll_capture(
    handle: SourceHandle,
    fps: u32,
    quality: u8,
    output_width: u32,
    output_height: u32,
    dir: &Path,
    shared: &Arc<Mutex<Shared>>,
    stop: &Arc<AtomicBool>,
) {
    let interval = Duration::from_secs_f64(1.0 / f64::from(fps.max(1)));
    let started = Instant::now();
    let mut writer = FrameWriter::new(dir, quality, output_width, output_height, shared, fps);
    let mut consecutive_errors = 0u32;
    let mut failed = false;

    while !stop.load(Ordering::Relaxed) {
        let target = started + interval.mul_f64(f64::from(writer.next_slot));
        let now = Instant::now();
        if target > now {
            std::thread::sleep(target - now);
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }

        match handle.capture() {
            Ok(image) => {
                consecutive_errors = 0;
                let t_ms = started.elapsed().as_millis() as u64;
                if let Err(error) = writer.push(&image, t_ms) {
                    set_error(shared, error.to_string());
                    failed = true;
                    break;
                }
            }
            Err(error) => {
                consecutive_errors += 1;
                if consecutive_errors >= 5 {
                    set_error(shared, error.to_string());
                    failed = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    if !failed {
        let _ = writer.pad_to(started.elapsed().as_millis() as u64);
    }
}

fn spawn_cursor(
    bounds: PointerBounds,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    cursor::spawn_sampler(bounds, stop, move |sample| {
        shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .cursor
            .push(sample);
    })
}

pub(crate) fn resize_rgba(image: &RgbaImage, width: u32, height: u32) -> Result<Vec<u8>> {
    let source = fast_image_resize::images::Image::from_vec_u8(
        image.width(),
        image.height(),
        image.as_raw().clone(),
        fast_image_resize::PixelType::U8x4,
    )
    .map_err(|error| CaptureError::Backend(error.to_string()))?;
    let mut destination =
        fast_image_resize::images::Image::new(width, height, fast_image_resize::PixelType::U8x4);
    let options = fast_image_resize::ResizeOptions::new().resize_alg(
        fast_image_resize::ResizeAlg::Interpolation(fast_image_resize::FilterType::Bilinear),
    );
    fast_image_resize::Resizer::new()
        .resize(&source, &mut destination, Some(&options))
        .map_err(|error| CaptureError::Backend(error.to_string()))?;
    Ok(destination.buffer().to_vec())
}

fn save_jpeg(
    image: &RgbaImage,
    path: &Path,
    quality: u8,
    output_width: u32,
    output_height: u32,
) -> Result<()> {
    let data = if image.width() != output_width || image.height() != output_height {
        resize_rgba(image, output_width, output_height)?
    } else {
        image.as_raw().clone()
    };
    jpeg_encoder::Encoder::new_file(path, quality)
        .map_err(|error| CaptureError::Backend(error.to_string()))?
        .encode(
            &data,
            output_width as u16,
            output_height as u16,
            jpeg_encoder::ColorType::Rgba,
        )
        .map_err(|error| CaptureError::Backend(error.to_string()))?;
    Ok(())
}

fn write_preview(image: &RgbaImage, path: &Path) {
    let width = 960u32.min(image.width().max(1));
    let height = (image.height() as f64 * f64::from(width) / f64::from(image.width().max(1)))
        .round()
        .max(1.0) as u32;
    let _ = save_jpeg(image, path, 80, width, height);
}

/// Read a frame and return it as a JPEG data URL (editor preview and live thumbnail).
pub fn frame_data_url(dir: &Path, file: &str) -> Result<String> {
    let image = image::open(frame_path(dir, file))?.to_rgba8();
    encode_jpeg_base64(&image, 85)
        .ok_or_else(|| CaptureError::Backend("cannot encode preview frame".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slow_capture_is_padded_to_a_constant_rate() {
        let dir = crate::scratch_dir(&format!(
            "curiorec-writer-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(dir.join("frames")).unwrap();
        let shared = Arc::new(Mutex::new(Shared {
            running: true,
            started: Instant::now(),
            frames: Vec::new(),
            cursor: Vec::new(),
            preview_path: None,
            error: None,
        }));
        let image = RgbaImage::from_pixel(8, 8, image::Rgba([200, 100, 50, 255]));
        let mut writer = FrameWriter::new(&dir, 80, 8, 8, &shared, 10);
        writer.push(&image, 0).unwrap();
        writer.push(&image, 350).unwrap();
        writer.pad_to(550).unwrap();

        let state = shared.lock().unwrap();
        assert_eq!(state.frames.len(), 6);
        assert_eq!(
            state.frames.iter().map(|f| f.t_ms).collect::<Vec<_>>(),
            vec![0, 100, 200, 300, 400, 500]
        );
        for frame in &state.frames {
            assert!(dir.join("frames").join(&frame.file).exists());
        }
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }
}
