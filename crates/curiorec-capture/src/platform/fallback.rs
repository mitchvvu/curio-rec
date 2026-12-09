//! Fallback capture for platforms without a dedicated backend (Linux and others).
//!
//! Video keeps using `xcap` (X11 / PipeWire on Linux, whatever xcap selects). System audio is not
//! available through this path yet, so asking for it is an explicit error instead of a silent empty
//! track.

use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};

use crate::platform::{Message, report_error};
use crate::sources::CaptureSource;
use crate::{CaptureError, Result};

pub mod video {
    use super::*;

    pub fn run(
        source: &CaptureSource,
        fps: u32,
        sender: SyncSender<Message>,
        stop: Arc<AtomicBool>,
        error: Arc<Mutex<Option<String>>>,
    ) {
        if let Err(failure) = super::super::xcap_capture::run(source, fps, &sender, &stop) {
            let message = failure.to_string();
            *error.lock().unwrap_or_else(|e| e.into_inner()) = Some(message.clone());
            report_error(&sender, message);
        }
    }
}

pub mod audio {
    use super::*;

    /// No loopback backend on this platform.
    pub struct Backend;

    impl Backend {
        pub fn start(_path: &Path) -> Result<Self> {
            Err(CaptureError::Backend(
                "system audio capture is not implemented on this platform yet".into(),
            ))
        }

        pub fn sample_rate(&self) -> u32 {
            48_000
        }

        pub fn channels(&self) -> u32 {
            2
        }

        pub fn stop(self) -> Result<()> {
            Ok(())
        }
    }
}
