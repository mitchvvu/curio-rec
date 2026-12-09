//! ScreenCaptureKit video capture, driven by the Objective-C shim.

use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::platform::{Frame, Message, report_error, send_frame};
use crate::sources::{CaptureSource, SourceKind};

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
    sender: SyncSender<Message>,
    stop: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
}

pub(super) fn run(
    source: &CaptureSource,
    fps: u32,
    sender: SyncSender<Message>,
    stop: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
) {
    let (display_id, window_id) = match source.kind {
        SourceKind::Monitor => (
            source
                .id
                .split_once(':')
                .and_then(|(_, raw)| raw.parse::<u32>().ok())
                .unwrap_or(0),
            0u64,
        ),
        SourceKind::Window => (
            0u32,
            source
                .id
                .split_once(':')
                .and_then(|(_, raw)| raw.parse::<u64>().ok())
                .unwrap_or(0),
        ),
    };

    let context = Box::into_raw(Box::new(Context {
        sender: sender.clone(),
        stop: stop.clone(),
        error: error.clone(),
    }));
    let mut message = [0 as c_char; 512];

    let handle = unsafe {
        cr_sck_start(
            display_id,
            window_id,
            fps,
            0,
            Some(on_frame),
            None,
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
            "ScreenCaptureKit could not start the stream".to_string()
        } else {
            text
        };
        *error.lock().unwrap_or_else(|e| e.into_inner()) = Some(text.clone());
        report_error(&sender, text);
        unsafe { drop(Box::from_raw(context)) };
        return;
    }

    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(20));
    }

    unsafe {
        cr_sck_stop(handle);
        drop(Box::from_raw(context));
    }
}

unsafe extern "C" fn on_frame(
    data: *const u8,
    width: u32,
    height: u32,
    stride: u32,
    context: *mut c_void,
) {
    if data.is_null() || context.is_null() || width == 0 || height == 0 {
        return;
    }
    let context = unsafe { &*(context as *const Context) };
    let row = width as usize * 4;
    if (stride as usize) < row {
        return;
    }
    let mut rgba = Vec::with_capacity(row * height as usize);
    for y in 0..height as usize {
        let start = unsafe { data.add(y * stride as usize) };
        let slice = unsafe { std::slice::from_raw_parts(start, row) };
        rgba.extend_from_slice(slice);
    }
    match Frame::new(width, height, rgba) {
        Ok(frame) => send_frame(&context.sender, frame),
        Err(failure) => report_error(&context.sender, failure.to_string()),
    }
}

unsafe extern "C" fn on_error(message: *const c_char, context: *mut c_void) {
    if context.is_null() {
        return;
    }
    let context = unsafe { &*(context as *const Context) };
    let text = if message.is_null() {
        "ScreenCaptureKit stopped unexpectedly".to_string()
    } else {
        unsafe { std::ffi::CStr::from_ptr(message) }
            .to_string_lossy()
            .to_string()
    };
    *context.error.lock().unwrap_or_else(|e| e.into_inner()) = Some(text.clone());
    report_error(&context.sender, text);
}

/// Probe the shim so the UI can hide the system-audio switch on macOS 12.
#[allow(dead_code)]
pub fn audio_supported() -> bool {
    unsafe { cr_sck_audio_available() != 0 }
}
