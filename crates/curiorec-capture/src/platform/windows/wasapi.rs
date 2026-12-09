//! WASAPI loopback: record what the machine is playing.
//!
//! This is the same mechanism OBS uses for its "Desktop Audio" source. The default *render* device
//! is opened as a capture stream with `AUDCLNT_STREAMFLAGS_LOOPBACK`, so no virtual cable is needed.
//! The shared-mode mix format is usually 48 kHz float32 stereo; we convert it to 16-bit PCM and let
//! [`crate::wav`] finalize the file.
//!
//! If nothing is playing, WASAPI's loopback stream delivers no packets. Gaps are padded with silence
//! against the wall clock, so the track stays the same length as the video.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use windows::Win32::Media::Audio::{
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, WAVEFORMATEX, eConsole, eRender,
};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize,
};
use windows::core::GUID;

use crate::Result;
use crate::wav::PcmSink;

const CLSID_MMDEVICEENUMERATOR: GUID = GUID::from_u128(0xbcde0395_e52f_467c_8e3d_c4579291692e);
const KSDATAFORMAT_SUBTYPE_PCM: GUID = GUID::from_u128(0x0000_0001_0000_0010_8000_00aa_0038_9b71);
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x0000_0003_0000_0010_8000_00aa_0038_9b71);

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xfffe;

/// How the shared-mode mix format stores one sample.
#[derive(Clone, Copy)]
enum SampleKind {
    F32,
    I16,
    I32,
}

/// A running loopback capture.
pub struct Backend {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    sample_rate: u32,
    channels: u32,
    error: Arc<Mutex<Option<String>>>,
}

impl Backend {
    pub fn start(path: &Path) -> Result<Self> {
        let (ready_sender, ready) = sync_channel::<std::result::Result<(u32, u32), String>>(1);
        let stop = Arc::new(AtomicBool::new(false));
        let error = Arc::new(Mutex::new(None));

        let thread = {
            let stop = stop.clone();
            let error = error.clone();
            let path = path.to_path_buf();
            std::thread::Builder::new()
                .name("curiorec-wasapi".into())
                .spawn(move || {
                    if let Err(failure) = run(&path, &ready_sender, &stop) {
                        let message = failure.to_string();
                        *error.lock().unwrap_or_else(|e| e.into_inner()) = Some(message);
                    }
                })
                .map_err(crate::CaptureError::Io)?
        };

        match ready.recv_timeout(Duration::from_secs(6)) {
            Ok(Ok((sample_rate, channels))) => Ok(Self {
                stop,
                thread: Some(thread),
                sample_rate,
                channels,
                error,
            }),
            Ok(Err(message)) => {
                stop.store(true, Ordering::Relaxed);
                let _ = thread.join();
                Err(crate::CaptureError::Backend(message))
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                let _ = thread.join();
                Err(crate::CaptureError::Backend(
                    "WASAPI loopback did not start in time".into(),
                ))
            }
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> u32 {
        self.channels
    }

    pub fn stop(mut self) -> Result<()> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        if let Some(message) = self.error.lock().unwrap_or_else(|e| e.into_inner()).take() {
            return Err(crate::CaptureError::Backend(message));
        }
        Ok(())
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct ComGuard(bool);

impl ComGuard {
    fn new() -> Self {
        Self(unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok())
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

fn run(
    path: &Path,
    ready: &SyncSender<std::result::Result<(u32, u32), String>>,
    stop: &Arc<AtomicBool>,
) -> Result<()> {
    let com = ComGuard::new();

    let stream = unsafe { open_stream() };
    let (client, capture, format, sample_rate, samples, channels, kind) = match stream {
        Ok(stream) => stream,
        Err(message) => {
            let _ = ready.try_send(Err(message.clone()));
            return Err(crate::CaptureError::Backend(message));
        }
    };
    let _ = ready.try_send(Ok((sample_rate, channels)));

    let mut sink = PcmSink::create(path)?;
    unsafe { client.Start() }.map_err(|error| {
        crate::CaptureError::Backend(format!("cannot start WASAPI loopback: {error}"))
    })?;

    let started = Instant::now();
    let mut written_frames: u64 = 0;
    let mut converter = Converter {
        kind,
        source_channels: samples,
        output_channels: channels,
        buffer: Vec::new(),
    };

    while !stop.load(Ordering::Relaxed) {
        let mut got_packets = false;
        loop {
            let packet = unsafe { capture.GetNextPacketSize() }.map_err(|error| {
                crate::CaptureError::Backend(format!("WASAPI packet size: {error}"))
            })?;
            if packet == 0 {
                break;
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            unsafe {
                capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, None)
                    .map_err(|error| {
                        crate::CaptureError::Backend(format!("WASAPI capture buffer: {error}"))
                    })?;
            }
            if frames > 0 {
                if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                    converter.silence(frames);
                } else {
                    converter.convert(data, frames);
                }
                sink.write(&converter.buffer)?;
                written_frames = written_frames.saturating_add(u64::from(frames));
            }
            unsafe { capture.ReleaseBuffer(frames) }.map_err(|error| {
                crate::CaptureError::Backend(format!("WASAPI release buffer: {error}"))
            })?;
            got_packets = true;
        }

        // Keep the track on the wall clock. Loopback delivers nothing while the render device is
        // idle, so the missing time becomes silence rather than a shorter track.
        let expected = (started.elapsed().as_secs_f64() * f64::from(sample_rate)) as u64;
        let tolerance = u64::from(sample_rate) / 20; // 50 ms
        if expected > written_frames.saturating_add(tolerance) {
            let missing = expected - written_frames;
            converter.silence(u32::try_from(missing).unwrap_or(u32::MAX));
            sink.write(&converter.buffer)?;
            written_frames = expected;
        }

        if !got_packets {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    unsafe { client.Stop() }.ok();
    let expected = (started.elapsed().as_secs_f64() * f64::from(sample_rate)) as u64;
    if expected > written_frames {
        let missing = expected - written_frames;
        converter.silence(u32::try_from(missing).unwrap_or(u32::MAX));
        sink.write(&converter.buffer)?;
    }
    sink.flush();
    unsafe { CoTaskMemFree(Some(format as *const core::ffi::c_void)) };
    drop(com);
    Ok(())
}

type Stream = (
    IAudioClient,
    IAudioCaptureClient,
    *mut WAVEFORMATEX,
    u32,
    u32,
    u32,
    SampleKind,
);

unsafe fn open_stream() -> std::result::Result<Stream, String> {
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&CLSID_MMDEVICEENUMERATOR, None, CLSCTX_ALL)
                .map_err(|error| format!("cannot open the audio device enumerator: {error}"))?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .map_err(|error| {
                format!("cannot find the default playback device for system audio: {error}")
            })?;
        let client: IAudioClient = device
            .Activate(CLSCTX_ALL, None)
            .map_err(|error| format!("cannot activate the playback device: {error}"))?;
        let format = client
            .GetMixFormat()
            .map_err(|error| format!("cannot read the playback mix format: {error}"))?;
        if format.is_null() {
            return Err("the playback device returned no mix format".into());
        }
        let info = description(format)?;
        client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                AUDCLNT_STREAMFLAGS_LOOPBACK,
                2_000_000, // 200 ms; loopback requires a non-zero buffer
                0,
                format,
                None,
            )
            .map_err(|error| {
                CoTaskMemFree(Some(format as *const core::ffi::c_void));
                format!("cannot open the system-audio loopback stream: {error}")
            })?;
        let capture: IAudioCaptureClient = client.GetService().map_err(|error| {
            CoTaskMemFree(Some(format as *const core::ffi::c_void));
            format!("cannot get the loopback capture interface: {error}")
        })?;
        Ok((client, capture, format, info.0, info.1, info.2, info.3))
    }
}

/// `(sample_rate, source_channels, output_channels, kind)`.
unsafe fn description(
    format: *const WAVEFORMATEX,
) -> std::result::Result<(u32, u32, u32, SampleKind), String> {
    unsafe {
        if format.is_null() {
            return Err("the playback device reported no mix format".into());
        }
        let base = *format;
        if base.nChannels == 0 || base.nSamplesPerSec == 0 {
            return Err("the playback device reported an empty mix format".into());
        }
        let tag = base.wFormatTag;
        let bits = base.wBitsPerSample;
        let sub = if tag == WAVE_FORMAT_EXTENSIBLE {
            // The first bytes of WAVEFORMATEXTENSIBLE after the base structure are the extension.
            let extensible = *(format as *const windows::Win32::Media::Audio::WAVEFORMATEXTENSIBLE);
            Some(extensible.SubFormat)
        } else {
            None
        };
        let kind = match tag {
            WAVE_FORMAT_IEEE_FLOAT if bits == 32 => SampleKind::F32,
            WAVE_FORMAT_PCM if bits == 16 => SampleKind::I16,
            WAVE_FORMAT_PCM if bits == 32 => SampleKind::I32,
            WAVE_FORMAT_EXTENSIBLE => match sub {
                Some(sub) if sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT && bits == 32 => {
                    SampleKind::F32
                }
                Some(sub) if sub == KSDATAFORMAT_SUBTYPE_PCM && bits == 16 => SampleKind::I16,
                Some(sub) if sub == KSDATAFORMAT_SUBTYPE_PCM && bits == 32 => SampleKind::I32,
                _ => {
                    return Err(format!(
                        "the playback device uses an unsupported sample format (tag {tag}, {bits} bits)"
                    ));
                }
            },
            _ => {
                return Err(format!(
                    "the playback device uses an unsupported sample format (tag {tag}, {bits} bits)"
                ));
            }
        };
        let source_channels = u32::from(base.nChannels);
        let output_channels = if source_channels == 1 {
            2
        } else {
            source_channels.min(2)
        };
        Ok((base.nSamplesPerSec, source_channels, output_channels, kind))
    }
}

struct Converter {
    kind: SampleKind,
    source_channels: u32,
    output_channels: u32,
    buffer: Vec<u8>,
}

impl Converter {
    fn convert(&mut self, data: *const u8, frames: u32) {
        self.buffer.clear();
        self.buffer
            .reserve(frames as usize * self.output_channels as usize * 2);
        let sample_size = match self.kind {
            SampleKind::F32 | SampleKind::I32 => 4usize,
            SampleKind::I16 => 2usize,
        };
        for frame in 0..frames as usize {
            for channel in 0..self.output_channels as usize {
                let source_channel = channel.min(self.source_channels.saturating_sub(1) as usize);
                let offset = (frame * self.source_channels as usize + source_channel) * sample_size;
                let value = unsafe { read_sample(data.add(offset), self.kind) };
                self.buffer.extend_from_slice(&value.to_le_bytes());
            }
        }
    }

    fn silence(&mut self, frames: u32) {
        self.buffer.clear();
        self.buffer
            .resize(frames as usize * self.output_channels as usize * 2, 0);
    }
}

unsafe fn read_sample(data: *const u8, kind: SampleKind) -> i16 {
    unsafe {
        match kind {
            SampleKind::F32 => {
                let value = std::ptr::read_unaligned(data as *const f32);
                (value.clamp(-1.0, 1.0) * 32_767.0).round() as i16
            }
            SampleKind::I16 => std::ptr::read_unaligned(data as *const i16),
            SampleKind::I32 => (std::ptr::read_unaligned(data as *const i32) >> 16) as i16,
        }
    }
}
