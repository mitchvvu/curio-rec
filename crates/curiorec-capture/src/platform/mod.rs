//! Platform capture backends.
//!
//! The recorder needs two things from the platform: a stream of the selected monitor or window as
//! RGBA frames, and a stream of what the machine is playing (system audio). Both are captured with
//! the native API of each platform instead of a cross-platform wrapper:
//!
//! - **Windows**: Windows Graphics Capture (WGC) for monitors and windows, WASAPI loopback for
//!   system audio. WGC captures the window's own surface, so minimized/occluded windows and
//!   hardware-accelerated windows record correctly, and the pointer is excluded (CurioRec draws its
//!   own cursor overlay from the recorded track).
//! - **macOS**: ScreenCaptureKit for both video and audio (`SCStream` with `capturesAudio`), through
//!   a small Objective-C shim because the screen-capture APIs are Objective-C only.
//! - **Other platforms**: the `xcap` fallback keeps the old frame-capture behaviour; system audio is
//!   not available there yet.
//!
//! The rest of the crate only sees [`VideoCapture`] and [`SystemAudioRecorder`], so the encoder path
//! is platform independent.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::sources::CaptureSource;
use crate::{CaptureError, Result, SystemAudioCapture, wav};

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as video_backend;
#[cfg(windows)]
use windows::wasapi as audio_backend;

#[cfg(any(target_os = "macos", feature = "macos-check"))]
mod macos;
#[cfg(all(target_os = "macos", not(feature = "macos-check")))]
use macos::{audio as audio_backend, sck as video_backend};

#[cfg(not(any(windows, target_os = "macos")))]
mod fallback;
#[cfg(not(any(windows, target_os = "macos")))]
use fallback::{audio as audio_backend, video as video_backend};

mod xcap_capture;

/// One captured frame, tightly packed RGBA (top-down rows).
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl Frame {
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> Result<Self> {
        if width == 0 || height == 0 {
            return Err(CaptureError::Backend(
                "the capture backend produced an empty frame".into(),
            ));
        }
        let expected = width as usize * height as usize * 4;
        if data.len() < expected {
            return Err(CaptureError::Backend(format!(
                "the capture backend produced {} bytes for a {width}x{height} frame",
                data.len()
            )));
        }
        Ok(Self {
            width,
            height,
            data,
        })
    }
}

pub(crate) enum Message {
    Frame(Frame),
    Error(String),
}

/// A running video capture. The first frame is returned with the handle so the encoder can be
/// started with the real pixel size instead of guessing it.
pub struct VideoCapture {
    width: u32,
    height: u32,
    receiver: Receiver<Message>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    error: Arc<Mutex<Option<String>>>,
}

impl VideoCapture {
    pub fn start(source: &CaptureSource, fps: u32) -> Result<(Self, Frame)> {
        let (sender, receiver) = sync_channel::<Message>(3);
        let stop = Arc::new(AtomicBool::new(false));
        let error = Arc::new(Mutex::new(None));

        let thread = {
            let source = source.clone();
            let stop = stop.clone();
            let error = error.clone();
            std::thread::Builder::new()
                .name("curiorec-video".into())
                .spawn(move || {
                    video_backend::run(&source, fps, sender, stop, error);
                })
                .map_err(CaptureError::Io)?
        };

        match receiver.recv_timeout(Duration::from_secs(8)) {
            Ok(Message::Frame(frame)) => Ok((
                Self {
                    width: frame.width,
                    height: frame.height,
                    receiver,
                    stop,
                    thread: Some(thread),
                    error,
                },
                frame,
            )),
            Ok(Message::Error(message)) => {
                stop.store(true, Ordering::Relaxed);
                let _ = thread.join();
                Err(CaptureError::Backend(message))
            }
            Err(RecvTimeoutError::Timeout) => {
                stop.store(true, Ordering::Relaxed);
                let _ = thread.join();
                Err(CaptureError::Backend(
                    "the screen capture backend did not deliver a first frame".into(),
                ))
            }
            Err(RecvTimeoutError::Disconnected) => {
                let _ = thread.join();
                Err(CaptureError::Backend(
                    "the screen capture backend stopped before the first frame".into(),
                ))
            }
        }
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Option<Frame> {
        match self.receiver.recv_timeout(timeout) {
            Ok(Message::Frame(frame)) => Some(frame),
            Ok(Message::Error(message)) => {
                *self.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(message);
                None
            }
            Err(RecvTimeoutError::Timeout) | Err(RecvTimeoutError::Disconnected) => None,
        }
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn stop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for VideoCapture {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Share a frame with the encoder, dropping it when the encoder is behind. The encoder fills
/// missed slots with the previous frame, so a late frame is worth less than a fresh one.
pub(crate) fn send_frame(sender: &SyncSender<Message>, frame: Frame) {
    let _ = sender.try_send(Message::Frame(frame));
}

pub(crate) fn report_error(sender: &SyncSender<Message>, error: impl Into<String>) {
    let _ = sender.try_send(Message::Error(error.into()));
}

/// Record what the machine plays. The platform backend writes raw 16-bit PCM; [`stop`] wraps it in
/// a WAV file and reports the track's timing.
pub struct SystemAudioRecorder {
    pcm: std::path::PathBuf,
    wav: std::path::PathBuf,
    backend: audio_backend::Backend,
    sample_rate: u32,
    channels: u32,
    offset_ms: u64,
}

impl SystemAudioRecorder {
    pub fn start(dir: &std::path::Path, started: Instant) -> Result<Self> {
        let pcm = wav::pcm_path(dir, "system_audio");
        let wav_path = wav::wav_path(dir, "system_audio");
        let _ = std::fs::remove_file(&pcm);
        let _ = std::fs::remove_file(&wav_path);
        let backend = audio_backend::Backend::start(&pcm)?;
        // The backend starts writing when it reports ready, so the offset is measured after it
        // returns; measuring before would blame the device startup on a video delay.
        let offset_ms = started.elapsed().as_millis() as u64;
        let sample_rate = backend.sample_rate();
        let channels = backend.channels();
        Ok(Self {
            pcm,
            wav: wav_path,
            backend,
            sample_rate,
            channels,
            offset_ms,
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn stop(self) -> Option<SystemAudioCapture> {
        let _ = self.backend.stop();
        let duration_ms = wav::finish(&self.pcm, &self.wav, self.sample_rate, self.channels)?;
        Some(SystemAudioCapture {
            device: "System Audio (loopback)".into(),
            file: wav::file_name(&self.wav),
            sample_rate: self.sample_rate,
            channels: self.channels,
            offset_ms: self.offset_ms,
            duration_ms,
        })
    }

    pub fn abort(self) {
        let _ = self.backend.stop();
        let _ = std::fs::remove_file(&self.pcm);
        let _ = std::fs::remove_file(&self.wav);
    }
}

/// Whether this build can record system audio on this platform (WASAPI loopback / SCK audio).
pub fn system_audio_supported() -> bool {
    #[cfg(windows)]
    {
        true
    }
    #[cfg(target_os = "macos")]
    {
        macos::sck::audio_supported()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        false
    }
}

/// A frame interval for `fps`, kept in one place so backends pace themselves the same way.
pub(crate) fn interval(fps: u32) -> Duration {
    Duration::from_secs_f64(1.0 / f64::from(fps.clamp(1, 240)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_a_truncated_frame() {
        assert!(Frame::new(4, 4, vec![0; 16]).is_err());
        assert!(Frame::new(4, 4, vec![0; 64]).is_ok());
        assert!(Frame::new(0, 4, vec![]).is_err());
    }
}
