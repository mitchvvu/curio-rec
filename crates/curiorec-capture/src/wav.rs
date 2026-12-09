//! Canonical PCM WAV files.
//!
//! Both audio recorders (microphone and system audio) stream raw 16-bit little-endian PCM to a
//! `.pcm` file while recording. Raw PCM has no header to finalize, so stopping is just a process or
//! thread join; the WAV header is written afterwards so the file is readable everywhere.

use std::io::Write;
use std::path::{Path, PathBuf};

use crate::{CaptureError, Result};

/// Bytes per sample of the PCM these recorders write.
pub const BYTES_PER_SAMPLE: u64 = 2;

/// Add a canonical 44-byte PCM WAV header and copy the raw samples into place.
pub fn wrap_wav(
    pcm: &Path,
    wav: &Path,
    bytes: u64,
    sample_rate: u32,
    channels: u32,
) -> std::io::Result<()> {
    let data = u32::try_from(bytes).unwrap_or(u32::MAX);
    let sample_rate = sample_rate.max(1);
    let channels = channels.max(1);
    let block_align = channels * BYTES_PER_SAMPLE as u32;
    let mut output = std::fs::File::create(wav)?;
    output.write_all(b"RIFF")?;
    output.write_all(&(36u32.saturating_add(data)).to_le_bytes())?;
    output.write_all(b"WAVE")?;
    output.write_all(b"fmt ")?;
    output.write_all(&16u32.to_le_bytes())?;
    output.write_all(&1u16.to_le_bytes())?;
    output.write_all(&(channels as u16).to_le_bytes())?;
    output.write_all(&sample_rate.to_le_bytes())?;
    output.write_all(&(sample_rate * block_align).to_le_bytes())?;
    output.write_all(&(block_align as u16).to_le_bytes())?;
    output.write_all(&16u16.to_le_bytes())?;
    output.write_all(b"data")?;
    output.write_all(&data.to_le_bytes())?;
    let mut input = std::fs::File::open(pcm)?;
    std::io::copy(&mut input, &mut output)?;
    Ok(())
}

/// Duration of a raw PCM file in milliseconds.
pub fn pcm_duration_ms(bytes: u64, sample_rate: u32, channels: u32) -> u64 {
    let frame_bytes = u64::from(sample_rate.max(1)) * u64::from(channels.max(1)) * BYTES_PER_SAMPLE;
    if frame_bytes == 0 {
        return 0;
    }
    bytes.saturating_mul(1_000) / frame_bytes
}

/// Wrap `pcm` as `wav` and return the duration, or `None` when nothing was written.
pub fn finish(pcm: &Path, wav: &Path, sample_rate: u32, channels: u32) -> Option<u64> {
    let bytes = std::fs::metadata(pcm).map(|meta| meta.len()).unwrap_or(0);
    if bytes == 0 {
        let _ = std::fs::remove_file(pcm);
        return None;
    }
    if wrap_wav(pcm, wav, bytes, sample_rate, channels).is_err() {
        let _ = std::fs::remove_file(pcm);
        return None;
    }
    let _ = std::fs::remove_file(pcm);
    Some(pcm_duration_ms(bytes, sample_rate, channels))
}

/// A raw PCM file that is being appended to by a capture thread.
pub struct PcmSink {
    file: std::fs::File,
    bytes: u64,
}

impl PcmSink {
    pub fn create(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = std::fs::File::create(path)?;
        Ok(Self { file, bytes: 0 })
    }

    pub fn write(&mut self, samples: &[u8]) -> Result<()> {
        self.file.write_all(samples)?;
        self.bytes = self.bytes.saturating_add(samples.len() as u64);
        Ok(())
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn flush(&mut self) {
        let _ = self.file.flush();
    }
}

/// Append `frames` silent stereo 16-bit samples. Used when a system-audio loopback delivers no
/// packets (nothing is playing) so the track keeps the recording's wall-clock length.
pub fn silence(path: &Path, frames: u64, channels: u32) -> Result<u64> {
    let bytes = frames.saturating_mul(u64::from(channels.max(1)) * BYTES_PER_SAMPLE);
    if bytes == 0 {
        return Ok(0);
    }
    let mut file = std::fs::OpenOptions::new().append(true).open(path)?;
    let chunk = vec![0u8; 64 * 1024];
    let mut left = bytes;
    while left > 0 {
        let n = usize::try_from(left.min(chunk.len() as u64)).unwrap_or(chunk.len());
        file.write_all(&chunk[..n])?;
        left -= n as u64;
    }
    Ok(bytes)
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "audio.wav".into())
}

pub fn pcm_path(dir: &Path, stem: &str) -> PathBuf {
    dir.join(format!("{stem}.pcm"))
}

pub fn wav_path(dir: &Path, stem: &str) -> PathBuf {
    dir.join(format!("{stem}.wav"))
}

/// Errors from a platform audio backend become `CaptureError::Backend`.
pub fn backend_error(message: impl Into<String>) -> CaptureError {
    CaptureError::Backend(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wraps_pcm_into_a_wav_with_the_right_header() {
        let dir = crate::scratch_dir("curiorec-wav-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pcm = dir.join("input.pcm");
        std::fs::write(&pcm, vec![0u8; 1_920]).unwrap();
        let wav = dir.join("output.wav");
        wrap_wav(&pcm, &wav, 1_920, 48_000, 1).unwrap();
        let bytes = std::fs::read(&wav).unwrap();
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[24..28], &48_000u32.to_le_bytes());
        assert_eq!(bytes.len(), 44 + 1_920);
        assert_eq!(pcm_duration_ms(1_920, 48_000, 1), 20);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
