//! Webcam capture through ffmpeg's DirectShow input.
//!
//! The screen recorder already owns its frame clock. The webcam is written as a second JPEG
//! sequence beside it (`camera/frame_000001.jpg`) at a modest square resolution, which the editor
//! previews and the export renderer composites as a corner bubble. ffmpeg is already required for
//! video export, so this avoids a second native capture stack.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::{CaptureError, Result};

/// Size of the square webcam sequence.
pub const CAMERA_SIZE: u32 = 360;
/// Webcam frame rate; the screen recording usually runs faster and repeats frames.
pub const CAMERA_FPS: u32 = 15;

/// Metadata for the captured webcam sequence.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraCapture {
    pub device: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Number of valid frames (frames are numbered from 1).
    pub frame_count: u32,
    /// Time between the screen recording clock and the first webcam frame.
    pub offset_ms: u64,
}

/// List DirectShow video devices. Other platforms return an empty list for now.
pub fn list_devices() -> Result<Vec<String>> {
    list_dshow_devices("(video)")
}

/// List DirectShow devices of one kind (`(video)` or `(audio)`).
pub(crate) fn list_dshow_devices(kind: &str) -> Result<Vec<String>> {
    #[cfg(windows)]
    {
        let mut command = Command::new("ffmpeg");
        command
            .args([
                "-hide_banner",
                "-list_devices",
                "true",
                "-f",
                "dshow",
                "-i",
                "dummy",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        hide_console(&mut command);
        let output = command.output().map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                CaptureError::Backend(
                    "ffmpeg was not found in PATH; install ffmpeg to record a device".into(),
                )
            } else {
                CaptureError::Io(error)
            }
        })?;
        let text = String::from_utf8_lossy(&output.stderr);
        Ok(parse_devices(&text, kind))
    }
    #[cfg(not(windows))]
    {
        let _ = kind;
        Ok(Vec::new())
    }
}

fn parse_devices(text: &str, kind: &str) -> Vec<String> {
    let mut devices = Vec::new();
    for line in text.lines() {
        if !line.contains(kind) {
            continue;
        }
        let Some(start) = line.find('"') else { continue };
        let rest = &line[start + 1..];
        let Some(end) = rest.find('"') else { continue };
        let name = rest[..end].trim();
        if !name.is_empty() && !devices.iter().any(|item: &String| item == name) {
            devices.push(name.to_string());
        }
    }
    devices
}

/// A running ffmpeg process writing `camera/frame_%06d.jpg`.
pub struct CameraRecorder {
    child: Child,
    dir: PathBuf,
    device: String,
    offset_ms: u64,
    width: u32,
    height: u32,
    fps: u32,
}

impl CameraRecorder {
    pub fn start(device: &str, recording_dir: &Path, started: Instant) -> Result<Self> {
        let dir = recording_dir.join("camera");
        std::fs::create_dir_all(&dir)?;

        let offset_ms = started.elapsed().as_millis() as u64;
        let pattern = dir.join("frame_%06d.jpg");
        let filter = format!(
            "crop=min(iw\\,ih):min(iw\\,ih),scale={size}:{size},fps={fps}",
            size = CAMERA_SIZE,
            fps = CAMERA_FPS
        );

        let mut command = Command::new("ffmpeg");
        command
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "dshow",
                "-rtbufsize",
                "256M",
                "-i",
                &format!("video={device}"),
                "-vf",
                &filter,
                "-q:v",
                "5",
                "-start_number",
                "1",
            ])
            .arg(&pattern)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        hide_console(&mut command);

        let mut child = command.spawn().map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                CaptureError::Backend(
                    "ffmpeg was not found in PATH; install ffmpeg to record a camera".into(),
                )
            } else {
                CaptureError::Io(error)
            }
        })?;

        // Give the device a moment to start. A wrong device name fails immediately and the error
        // should stop the recording before the user loses a take.
        std::thread::sleep(Duration::from_millis(350));
        if let Some(status) = child.try_wait().map_err(CaptureError::Io)? {
            let mut message = String::new();
            if let Some(mut stderr) = child.stderr.take() {
                use std::io::Read;
                let _ = stderr.read_to_string(&mut message);
            }
            let detail = message
                .lines()
                .filter(|line| !line.trim().is_empty())
                .next_back()
                .unwrap_or("the camera could not be opened");
            return Err(CaptureError::Backend(format!(
                "cannot start camera `{device}` (ffmpeg exited with {status}): {detail}"
            )));
        }
        // Keep ffmpeg's error pipe drained for the rest of the take; a full pipe would block it.
        if let Some(mut stderr) = child.stderr.take() {
            std::thread::spawn(move || {
                use std::io::Read;
                let mut sink = Vec::new();
                let _ = stderr.read_to_end(&mut sink);
            });
        }

        Ok(Self {
            child,
            dir,
            device: device.to_string(),
            offset_ms,
            width: CAMERA_SIZE,
            height: CAMERA_SIZE,
            fps: CAMERA_FPS,
        })
    }

    /// Stop ffmpeg, drop a truncated last frame and return the sequence metadata.
    pub fn stop(mut self) -> Option<CameraCapture> {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let frame_count = prune_and_count(&self.dir);
        if frame_count == 0 {
            return None;
        }
        Some(CameraCapture {
            device: self.device,
            width: self.width,
            height: self.height,
            fps: self.fps,
            frame_count,
            offset_ms: self.offset_ms,
        })
    }
}

/// Remove an incomplete final JPEG and return the highest valid frame number.
fn prune_and_count(dir: &Path) -> u32 {
    let mut numbers: Vec<u32> = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(rest) = name.strip_prefix("frame_") else {
            continue;
        };
        let Some(number) = rest.strip_suffix(".jpg") else {
            continue;
        };
        if let Ok(number) = number.parse::<u32>() {
            numbers.push(number);
        }
    }
    numbers.sort_unstable();
    while let Some(&last) = numbers.last() {
        let path = dir.join(format!("frame_{last:06}.jpg"));
        if image::image_dimensions(&path).is_ok() {
            return last;
        }
        let _ = std::fs::remove_file(path);
        numbers.pop();
    }
    0
}

#[cfg(windows)]
fn hide_console(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn hide_console(_command: &mut Command) {}

#[cfg(test)]
mod tests {
    use super::parse_devices;

    #[test]
    fn parses_dshow_device_lists() {
        let text = "[in#0 @ 1] \"OBS Virtual Camera\" (video)\n[in#0 @ 1] \"Mic\" (audio)\n";
        assert_eq!(parse_devices(text, "(video)"), vec!["OBS Virtual Camera"]);
        assert_eq!(parse_devices(text, "(audio)"), vec!["Mic"]);
    }
}
