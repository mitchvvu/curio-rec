//! Windows capture backends: Windows Graphics Capture for video (with a DXGI/GDI fallback) and
//! WASAPI loopback for the system audio track.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};

use crate::platform::{Message, report_error};

pub mod wasapi;
pub mod wgc;

/// Run the Windows video backend, falling back to `xcap` (DXGI Desktop Duplication for monitors,
/// GDI for windows) when WGC cannot start in this session.
pub(crate) fn run(
    source: &crate::sources::CaptureSource,
    fps: u32,
    sender: SyncSender<Message>,
    stop: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
) {
    let delivered = Arc::new(AtomicBool::new(false));
    if let Err(failure) = wgc::run(source, fps, sender.clone(), stop.clone(), delivered.clone()) {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        if delivered.load(Ordering::Relaxed) {
            // The failure happened mid-recording: report it instead of restarting the capture with
            // a different backend and changing the stream.
            let message = failure.to_string();
            *error.lock().unwrap_or_else(|e| e.into_inner()) = Some(message.clone());
            report_error(&sender, message);
            return;
        }
        // The session cannot use WGC (remote desktop, virtual display driver, denied capture).
        log::warn!("{failure}; falling back to DXGI/GDI capture");
        if let Err(fallback) = crate::platform::xcap_capture::run(source, fps, &sender, &stop) {
            let message = format!(
                "{}: {fallback}",
                crate::platform::xcap_capture::fallback_note(&failure)
            );
            *error.lock().unwrap_or_else(|e| e.into_inner()) = Some(message.clone());
            report_error(&sender, message);
        }
    }
}
