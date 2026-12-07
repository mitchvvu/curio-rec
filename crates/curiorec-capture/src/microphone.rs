//! Microphone capture through ffmpeg's DirectShow input.
//!
//! ffmpeg writes raw 48 kHz mono PCM while the screen recording runs. Raw PCM has no container
//! header to finalize, so stopping is just a process kill; the WAV header is written afterwards.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::{CaptureError, Result};

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u32 = 1;

/// Metadata for the recorded microphone track.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MicrophoneCapture {
    pub device: String,
    /// File name inside the recording directory.
    pub file: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub offset_ms: u64,
    pub duration_ms: u64,
}

/// List DirectShow audio devices.
pub fn list_devices() -> Result<Vec<String>> {
    crate::camera::list_dshow_devices("(audio)")
}

/// A running ffmpeg process writing raw PCM; [`stop`](Self::stop) wraps it in a WAV file.
pub struct MicrophoneRecorder {
    child: std::process::Child,
    pcm: PathBuf,
    wav: PathBuf,
    device: String,
    offset_ms: u64,
}

impl MicrophoneRecorder {
    pub fn start(device: &str, recording_dir: &Path, started: Instant) -> Result<Self> {
        let pcm = recording_dir.join("microphone.pcm");
        let wav = recording_dir.join("microphone.wav");
        let _ = std::fs::remove_file(&pcm);
        let _ = std::fs::remove_file(&wav);

        let offset_ms = started.elapsed().as_millis() as u64;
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
                "64M",
                "-i",
                &format!("audio={device}"),
                "-ac",
                &CHANNELS.to_string(),
                "-ar",
                &SAMPLE_RATE.to_string(),
                "-f",
                "s16le",
            ])
            .arg(&pcm)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        hide_console(&mut command);

        let mut child = command.spawn().map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                CaptureError::Backend(
                    "ffmpeg was not found in PATH; install ffmpeg to record a microphone".into(),
                )
            } else {
                CaptureError::Io(error)
            }
        })?;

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
                .unwrap_or("the microphone could not be opened");
            return Err(CaptureError::Backend(format!(
                "cannot start microphone `{device}` (ffmpeg exited with {status}): {detail}"
            )));
        }
        if let Some(mut stderr) = child.stderr.take() {
            std::thread::spawn(move || {
                use std::io::Read;
                let mut sink = Vec::new();
                let _ = stderr.read_to_end(&mut sink);
            });
        }

        Ok(Self {
            child,
            pcm,
            wav,
            device: device.to_string(),
            offset_ms,
        })
    }

    pub fn stop(mut self) -> Option<MicrophoneCapture> {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let bytes = std::fs::metadata(&self.pcm).map(|meta| meta.len()).unwrap_or(0);
        if bytes == 0 {
            let _ = std::fs::remove_file(&self.pcm);
            return None;
        }
        if wrap_wav(&self.pcm, &self.wav, bytes).is_err() {
            let _ = std::fs::remove_file(&self.pcm);
            return None;
        }
        let _ = std::fs::remove_file(&self.pcm);
        Some(MicrophoneCapture {
            device: self.device,
            file: self
                .wav
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| "microphone.wav".into()),
            sample_rate: SAMPLE_RATE,
            channels: CHANNELS,
            offset_ms: self.offset_ms,
            duration_ms: bytes * 1000 / (u64::from(SAMPLE_RATE) * u64::from(CHANNELS) * 2),
        })
    }
}

/// Add a canonical 44-byte PCM WAV header and stream the raw samples into place.
fn wrap_wav(pcm: &Path, wav: &Path, bytes: u64) -> std::io::Result<()> {
    let data = u32::try_from(bytes).unwrap_or(u32::MAX);
    let mut output = std::fs::File::create(wav)?;
    output.write_all(b"RIFF")?;
    output.write_all(&(36u32.saturating_add(data)).to_le_bytes())?;
    output.write_all(b"WAVE")?;
    output.write_all(b"fmt ")?;
    output.write_all(&16u32.to_le_bytes())?;
    output.write_all(&1u16.to_le_bytes())?;
    output.write_all(&(CHANNELS as u16).to_le_bytes())?;
    output.write_all(&SAMPLE_RATE.to_le_bytes())?;
    output.write_all(&(SAMPLE_RATE * CHANNELS * 2).to_le_bytes())?;
    output.write_all(&((CHANNELS * 2) as u16).to_le_bytes())?;
    output.write_all(&16u16.to_le_bytes())?;
    output.write_all(b"data")?;
    output.write_all(&data.to_le_bytes())?;
    let mut input = std::fs::File::open(pcm)?;
    std::io::copy(&mut input, &mut output)?;
    Ok(())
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
    use super::wrap_wav;

    #[test]
    fn wraps_raw_pcm_with_a_wav_header() {
        let dir = std::env::temp_dir().join("curiorec-mic-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pcm = dir.join("input.pcm");
        let wav = dir.join("output.wav");
        std::fs::write(&pcm, vec![0u8; 1_920]).unwrap();
        wrap_wav(&pcm, &wav, 1_920).unwrap();
        let bytes = std::fs::read(&wav).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(bytes.len(), 44 + 1_920);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
