//! Native monitor recording straight to a video file.
//!
//! Unlike the legacy `Recorder` (JPEG frame sequence) and the WebView2 path
//! (`getDisplayMedia` + `MediaRecorder` + ffmpeg frame extraction), this module
//! captures the selected monitor with the platform backend and pipes raw RGBA
//! frames into ffmpeg at a constant frame rate. The output is a normal
//! H.264/MP4 (or VP9/WebM) file; no intermediate image sequence is written.

use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use image::RgbaImage;
use serde::Serialize;

use crate::{
    CaptureError, Result,
    platform::VideoCapture,
    recorder::{RecorderStatus, output_size, resize_rgba},
    sources::resolve_source,
};

const MAX_FRAMES: u64 = 2_000_000;

/// Settings for a native video-file recording.
#[derive(Clone, Debug)]
pub struct VideoFileConfig {
    /// Source id from `sources::list_sources`, e.g. `monitor:1`.
    pub source_id: String,
    /// Destination file. `.mp4`/`.mov` write H.264, `.webm` writes VP9 when the
    /// encoder is `libvpx-vp9`.
    pub output_path: PathBuf,
    pub fps: u32,
    /// Frames wider than this are scaled down before they reach the encoder.
    pub max_width: u32,
    /// ffmpeg encoder name, e.g. `libx264`, `h264_nvenc`, `libvpx-vp9`.
    pub encoder: String,
}

impl VideoFileConfig {
    pub fn new(source_id: impl Into<String>, output_path: impl Into<PathBuf>) -> Self {
        Self {
            source_id: source_id.into(),
            output_path: output_path.into(),
            fps: 30,
            max_width: 1_920,
            encoder: "libx264".into(),
        }
    }
}

/// The finished video file.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoFile {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub duration_ms: u64,
    pub frames: u64,
}

struct Shared {
    frames: u64,
    width: u32,
    height: u32,
    preview_path: Option<String>,
    error: Option<String>,
    finished: bool,
}

/// A running native recording. `stop` finalizes the file, `abort` deletes it.
pub struct VideoFileRecorder {
    path: PathBuf,
    fps: u32,
    started: Instant,
    shared: Arc<Mutex<Shared>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl VideoFileRecorder {
    pub fn start(config: VideoFileConfig) -> Result<Self> {
        if let Some(parent) = config.output_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }

        let fps = config.fps.clamp(1, 60);
        // The capture and the encoder are opened synchronously: this gives the session the real
        // pixel size and the instant the movie's t=0. Doing it before the recorder returns keeps the
        // cursor and audio tracks on that same wall clock instead of on a backend's startup time.
        let (_, source) = resolve_source(&config.source_id)?;
        let (video, seed_frame) = VideoCapture::start(&source, fps)?;
        let (width, height) = (seed_frame.width, seed_frame.height);
        let (out_width, out_height) = output_size(width, height, config.max_width);
        let seed = fit(seed_frame.data, (width, height), (out_width, out_height))?;
        let mut child = spawn_ffmpeg(
            &config.output_path,
            out_width,
            out_height,
            fps,
            &config.encoder,
        )?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| CaptureError::Backend("ffmpeg stdin is unavailable".into()))?;
        let started = Instant::now();

        let shared = Arc::new(Mutex::new(Shared {
            frames: 0,
            width: out_width,
            height: out_height,
            preview_path: None,
            error: None,
            finished: false,
        }));
        let stop = Arc::new(AtomicBool::new(false));

        let thread = {
            let config = config.clone();
            let shared = shared.clone();
            let stop = stop.clone();
            std::thread::spawn(move || {
                let outcome = encode(
                    &config,
                    fps,
                    started,
                    &video,
                    seed,
                    (out_width, out_height),
                    stdin,
                    child,
                    &shared,
                    &stop,
                );
                let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
                if let Err(error) = outcome {
                    state.error = Some(error.to_string());
                }
                state.finished = true;
            })
        };

        Ok(Self {
            path: config.output_path,
            fps,
            started,
            shared,
            stop,
            thread: Some(thread),
        })
    }

    pub fn status(&self) -> RecorderStatus {
        let state = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        RecorderStatus {
            recording: !state.finished,
            elapsed_ms: self.started.elapsed().as_millis() as u64,
            frame_count: state.frames as usize,
            cursor_samples: 0,
            preview_path: state.preview_path.clone(),
            error: state.error.clone(),
        }
    }

    pub fn stop(mut self) -> Result<VideoFile> {
        self.shutdown();
        let state = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(error) = state.error.clone() {
            return Err(CaptureError::Backend(error));
        }
        if state.frames == 0 {
            return Err(CaptureError::Backend("no frames were captured".into()));
        }
        let duration_ms = ((state.frames as f64 * 1000.0) / f64::from(self.fps)).round() as u64;
        Ok(VideoFile {
            path: self.path.to_string_lossy().to_string(),
            width: state.width,
            height: state.height,
            fps: self.fps,
            duration_ms,
            frames: state.frames,
        })
    }

    pub fn abort(mut self) {
        self.shutdown();
        let _ = std::fs::remove_file(&self.path);
    }

    fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "internal encoder stage; the prepared capture arguments are already grouped"
)]
fn encode(
    config: &VideoFileConfig,
    fps: u32,
    started: Instant,
    video: &VideoCapture,
    seed: Vec<u8>,
    output: (u32, u32),
    mut stdin: ChildStdin,
    mut child: Child,
    shared: &Arc<Mutex<Shared>>,
    stop: &Arc<AtomicBool>,
) -> Result<()> {
    let pump = pump(
        video,
        &mut stdin,
        seed,
        output,
        fps,
        started,
        shared,
        stop,
        config
            .output_path
            .parent()
            .unwrap_or_else(|| Path::new(".")),
    );

    // Close the pipe before waiting: ffmpeg finalizes only after it reads EOF.
    drop(stdin);

    if let Err(error) = pump {
        let _ = child.wait();
        return Err(error);
    }

    let status = child.wait().map_err(CaptureError::Io)?;
    if !status.success() {
        return Err(CaptureError::Backend(format!(
            "ffmpeg exited with status {status}; check that the encoder `{}` is available",
            config.encoder
        )));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn pump(
    video: &VideoCapture,
    stdin: &mut ChildStdin,
    seed: Vec<u8>,
    output: (u32, u32),
    fps: u32,
    started: Instant,
    shared: &Arc<Mutex<Shared>>,
    stop: &Arc<AtomicBool>,
    preview_dir: &Path,
) -> Result<()> {
    let interval_ms = 1000.0 / f64::from(fps);
    let mut next_slot: u64 = 0;
    let mut preview_seq: u32 = 0;
    let mut last = seed;
    write_frame(stdin, &last, shared)?;
    publish_preview(&last, output, preview_dir, &mut preview_seq, shared);
    let mut last_preview = Instant::now();
    next_slot += 1;

    while !stop.load(Ordering::Relaxed) {
        if let Some(frame) = video.recv_timeout(Duration::from_millis(5)) {
            // A window can be resized mid-recording; resize every frame to the encoder's fixed
            // size instead of dropping it, which keeps the pipe valid.
            last = fit(frame.data, (frame.width, frame.height), output)?;
        }
        next_slot = fill_due(stdin, &last, next_slot, started, interval_ms, shared)?;
        if last_preview.elapsed() >= Duration::from_secs(1) {
            publish_preview(&last, output, preview_dir, &mut preview_seq, shared);
            last_preview = Instant::now();
        }
    }
    fill_due(stdin, &last, next_slot, started, interval_ms, shared)?;
    Ok(())
}

/// Drop a downscaled JPEG beside the movie once a second for the live preview.
fn publish_preview(
    frame: &[u8],
    dims: (u32, u32),
    dir: &Path,
    seq: &mut u32,
    shared: &Arc<Mutex<Shared>>,
) {
    let width = 960u32.min(dims.0.max(1));
    let height = ((f64::from(dims.1) * f64::from(width)) / f64::from(dims.0.max(1)))
        .round()
        .max(1.0) as u32;
    let data = if width < dims.0 {
        let Some(image) = RgbaImage::from_raw(dims.0, dims.1, frame.to_vec()) else {
            return;
        };
        match resize_rgba(&image, width, height) {
            Ok(data) => data,
            Err(_) => return,
        }
    } else {
        frame.to_vec()
    };
    // Rotating names defeat the webview's image cache.
    let path = dir.join(format!("preview_{}.jpg", *seq % 6));
    let encoded = jpeg_encoder::Encoder::new_file(&path, 80).is_ok_and(|encoder| {
        encoder
            .encode(
                &data,
                width as u16,
                height as u16,
                jpeg_encoder::ColorType::Rgba,
            )
            .is_ok()
    });
    if encoded {
        *seq = seq.wrapping_add(1);
        let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
        state.preview_path = Some(path.to_string_lossy().to_string());
    }
}

/// Extract the first frame next to the movie as `preview.jpg` for covers.
pub fn write_poster(video: &Path) -> Result<PathBuf> {
    let poster = video.with_file_name("preview.jpg");
    let mut command = Command::new("ffmpeg");
    hide_console(&mut command);
    let status = command
        .args(["-y", "-hide_banner", "-loglevel", "error", "-i"])
        .arg(video)
        .args(["-frames:v", "1", "-q:v", "3"])
        .arg(&poster)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(CaptureError::Io)?;
    if !status.success() {
        return Err(CaptureError::Backend(
            "ffmpeg could not extract the cover frame".into(),
        ));
    }
    Ok(poster)
}

/// Keep the pipe on the wall clock: write the latest frame once per elapsed slot.
fn fill_due(
    stdin: &mut ChildStdin,
    frame: &[u8],
    mut next_slot: u64,
    started: Instant,
    interval_ms: f64,
    shared: &Arc<Mutex<Shared>>,
) -> Result<u64> {
    let due = ((started.elapsed().as_millis() as f64) / interval_ms).floor() as u64;
    while next_slot < due && next_slot < MAX_FRAMES {
        write_frame(stdin, frame, shared)?;
        next_slot += 1;
    }
    Ok(next_slot)
}

fn write_frame(stdin: &mut ChildStdin, frame: &[u8], shared: &Arc<Mutex<Shared>>) -> Result<()> {
    stdin.write_all(frame)?;
    let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
    state.frames += 1;
    Ok(())
}

fn fit(raw: Vec<u8>, input: (u32, u32), output: (u32, u32)) -> Result<Vec<u8>> {
    if input == output {
        return Ok(raw);
    }
    let image = RgbaImage::from_raw(input.0, input.1, raw)
        .ok_or_else(|| CaptureError::Backend("capture delivered a malformed frame".into()))?;
    resize_rgba(&image, output.0, output.1)
}

fn spawn_ffmpeg(output: &Path, width: u32, height: u32, fps: u32, encoder: &str) -> Result<Child> {
    let mut command = Command::new("ffmpeg");
    hide_console(&mut command);
    command.args([
        "-y",
        "-hide_banner",
        "-loglevel",
        "error",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgba",
        "-s",
        &format!("{width}x{height}"),
        "-r",
        &fps.to_string(),
        "-i",
        "pipe:0",
    ]);
    command.args(["-c:v", encoder]);
    for flag in encoder_flags(encoder) {
        command.arg(flag);
    }
    command.args(["-pix_fmt", "yuv420p"]);
    if is_mp4(output) {
        command.args(["-movflags", "+faststart"]);
    }
    command.arg(output);
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            CaptureError::Backend("ffmpeg was not found in PATH".into())
        } else {
            CaptureError::Io(error)
        }
    })
}

fn encoder_flags(encoder: &str) -> Vec<&'static str> {
    match encoder {
        "libx264" => vec!["-preset", "veryfast", "-crf", "20"],
        "h264_nvenc" => vec!["-preset", "p5", "-cq", "21", "-b:v", "0"],
        "h264_qsv" => vec!["-preset", "veryfast", "-global_quality", "22"],
        "h264_amf" => vec![
            "-quality", "balanced", "-rc", "cqp", "-qp_i", "22", "-qp_p", "22",
        ],
        "libvpx-vp9" => vec!["-b:v", "0", "-crf", "32", "-row-mt", "1"],
        "libvpx" => vec!["-b:v", "8M"],
        _ => Vec::new(),
    }
}

fn is_mp4(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("mp4") | Some("mov") | Some("m4v")
    )
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_command: &mut Command) {}
