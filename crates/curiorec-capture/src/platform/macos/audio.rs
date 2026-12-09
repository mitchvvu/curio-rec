//! System audio on macOS: ScreenCaptureKit's audio stream.
//!
//! ScreenCaptureKit can only deliver audio as part of an `SCStream`, so this backend opens a second,
//! tiny stream (2×2 video, 1 fps) attached to the main display with `capturesAudio` on. macOS 13+
//! is required; there is no virtual-cable setup as with older macOS versions.

use std::ffi::{c_char, c_void};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::Result;
use crate::wav::PcmSink;

const SAMPLE_RATE: u32 = 48_000;
const CHANNELS: u32 = 2;

unsafe extern "C" {
    fn cr_sck_start(
        display_id: u32,
        window_id: u64,
        fps: u32,
        with_audio: i32,
        frame_cb: Option<FrameCallback>,
        audio_cb: Option<AudioCallback>,
        error_cb: Option<ErrorCallback>,
        ctx: *mut c_void,
        error_out: *mut c_char,
        error_len: usize,
    ) -> *mut c_void;
    fn cr_sck_stop(handle: *mut c_void);
    fn cr_sck_audio_available() -> i32;
}

type FrameCallback = unsafe extern "C" fn(*const u8, u32, u32, u32, *mut c_void);
type AudioCallback = unsafe extern "C" fn(*const i16, u32, u32, *mut c_void);
type ErrorCallback = unsafe extern "C" fn(*const c_char, *mut c_void);

struct Context {
    sink: Mutex<PcmSink>,
    started: Instant,
    written: AtomicU64,
    error: Arc<Mutex<Option<String>>>,
}

pub struct Backend {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    error: Arc<Mutex<Option<String>>>,
}

impl Backend {
    pub fn start(path: &Path) -> Result<Self> {
        if unsafe { cr_sck_audio_available() } == 0 {
            return Err(crate::CaptureError::Backend(
                "system audio capture needs macOS 13 or newer".into(),
            ));
        }
        let (ready_sender, ready) = sync_channel::<std::result::Result<(u32, u32), String>>(1);
        let stop = Arc::new(AtomicBool::new(false));
        let error = Arc::new(Mutex::new(None));

        let thread = {
            let stop = stop.clone();
            let error = error.clone();
            let path = path.to_path_buf();
            std::thread::Builder::new()
                .name("curiorec-sck-audio".into())
                .spawn(move || run(&path, &ready_sender, &stop, &error))
                .map_err(crate::CaptureError::Io)?
        };

        match ready.recv_timeout(Duration::from_secs(6)) {
            Ok(Ok(_)) => Ok(Self {
                stop,
                thread: Some(thread),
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
                    "ScreenCaptureKit audio did not start in time".into(),
                ))
            }
        }
    }

    pub fn sample_rate(&self) -> u32 {
        SAMPLE_RATE
    }

    pub fn channels(&self) -> u32 {
        CHANNELS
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

fn run(
    path: &Path,
    ready: &SyncSender<std::result::Result<(u32, u32), String>>,
    stop: &Arc<AtomicBool>,
    error: &Arc<Mutex<Option<String>>>,
) {
    let sink = match PcmSink::create(path) {
        Ok(sink) => sink,
        Err(failure) => {
            let _ = ready.try_send(Err(failure.to_string()));
            return;
        }
    };
    let context = Box::into_raw(Box::new(Context {
        sink: Mutex::new(sink),
        started: Instant::now(),
        written: AtomicU64::new(0),
        error: error.clone(),
    }));
    let mut message = [0 as c_char; 512];
    let handle = unsafe {
        cr_sck_start(
            0, // main display
            0,
            1,
            1,
            None,
            Some(on_audio),
            Some(on_error),
            context as *mut c_void,
            message.as_mut_ptr(),
            message.len(),
        )
    };
    if handle.is_null() {
        let text = unsafe { std::ffi::CStr::from_ptr(message.as_ptr()) }
            .to_string_lossy()
            .to_string();
        let text = if text.trim().is_empty() {
            "ScreenCaptureKit could not start the audio stream".to_string()
        } else {
            text
        };
        let _ = ready.try_send(Err(text));
        unsafe { drop(Box::from_raw(context)) };
        return;
    }
    let _ = ready.try_send(Ok((SAMPLE_RATE, CHANNELS)));

    while !stop.load(Ordering::Relaxed) {
        let context = unsafe { &*context };
        let expected = (context.started.elapsed().as_secs_f64() * f64::from(SAMPLE_RATE)) as u64;
        let written = context.written.load(Ordering::Relaxed);
        let tolerance = u64::from(SAMPLE_RATE) / 20;
        if expected > written.saturating_add(tolerance) {
            let mut sink = context.sink.lock().unwrap_or_else(|e| e.into_inner());
            write_silence(&mut sink, expected - written);
            context.written.store(expected, Ordering::Relaxed);
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    unsafe {
        cr_sck_stop(handle);
        drop(Box::from_raw(context));
    }
}

unsafe extern "C" fn on_audio(
    samples: *const i16,
    frames: u32,
    channels: u32,
    context: *mut c_void,
) {
    if samples.is_null() || context.is_null() || frames == 0 || channels == 0 {
        return;
    }
    let context = unsafe { &*(context as *const Context) };
    let bytes = (frames as usize)
        .saturating_mul(channels as usize)
        .saturating_mul(2);
    let slice = unsafe { std::slice::from_raw_parts(samples as *const u8, bytes) };
    let mut sink = context.sink.lock().unwrap_or_else(|e| e.into_inner());
    if sink.write(slice).is_ok() {
        context
            .written
            .fetch_add(u64::from(frames), Ordering::Relaxed);
    }
}

unsafe extern "C" fn on_error(message: *const c_char, context: *mut c_void) {
    if context.is_null() {
        return;
    }
    let context = unsafe { &*(context as *const Context) };
    let text = if message.is_null() {
        "ScreenCaptureKit audio stopped unexpectedly".to_string()
    } else {
        unsafe { std::ffi::CStr::from_ptr(message) }
            .to_string_lossy()
            .to_string()
    };
    *context.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(text);
}

fn write_silence(sink: &mut PcmSink, frames: u64) {
    let mut left = frames.saturating_mul(u64::from(CHANNELS) * 2);
    let chunk = [0u8; 8192];
    while left > 0 {
        let n = left.min(chunk.len() as u64) as usize;
        if sink.write(&chunk[..n]).is_err() {
            return;
        }
        left -= n as u64;
    }
}
