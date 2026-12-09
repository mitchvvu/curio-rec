//! Last-resort frame capture through `xcap`.
//!
//! Windows Graphics Capture is the primary backend, but it refuses to run in some sessions (remote
//! desktop, virtual display drivers, some older builds return `E_NOINTERFACE`/`E_ACCESSDENIED`). On
//! Windows this path uses DXGI Desktop Duplication for monitors and GDI for windows — the "DXGI +
//! our own cursor" fallback the design allows. Elsewhere `xcap` is the normal backend.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::SyncSender;
use std::time::Instant;

use crate::platform::{Frame, Message, report_error, send_frame};
use crate::sources::{CaptureSource, resolve_source};
use crate::{CaptureError, Result};

pub(crate) fn run(
    source: &CaptureSource,
    fps: u32,
    sender: &SyncSender<Message>,
    stop: &AtomicBool,
) -> Result<()> {
    let (handle, _) = resolve_source(&source.id)?;
    let interval = super::interval(fps);
    let mut next = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        let image = handle.capture()?;
        let (width, height) = (image.width(), image.height());
        match Frame::new(width, height, image.into_raw()) {
            Ok(frame) => send_frame(sender, frame),
            Err(failure) => report_error(sender, failure.to_string()),
        }
        next += interval;
        let now = Instant::now();
        if next > now {
            std::thread::sleep(next - now);
        } else {
            next = now;
        }
    }
    Ok(())
}

/// A human-readable explanation for a WGC failure, shown when the fallback also fails.
pub(crate) fn fallback_note(failure: &CaptureError) -> String {
    format!(
        "Windows Graphics Capture failed ({failure}); the DXGI/GDI fallback could not capture either"
    )
}
