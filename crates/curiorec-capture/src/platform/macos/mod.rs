//! macOS ScreenCaptureKit backend.
//!
//! ScreenCaptureKit (SCK) is Objective-C only, so this module wraps a small shim
//! (`sck_shim.m`, compiled by `build.rs` on macOS) that captures a display or a window, plus the
//! system audio stream, and forwards frames/audio to Rust callbacks.

pub mod audio;
pub mod sck;
