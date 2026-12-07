//! Cursor sampling against the captured area.
//!
//! Coordinates are normalized to the captured rectangle so a recording can be rendered at any
//! output size. Only Windows has a native implementation today; elsewhere recording continues
//! without a cursor track.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use curiorec_effects::CursorSample;

/// Position of the captured rectangle in virtual-desktop coordinates.
#[derive(Clone, Copy, Debug)]
pub struct PointerBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl PointerBounds {
    pub fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        Self {
            x,
            y,
            width: width.max(1),
            height: height.max(1),
        }
    }
}

/// A cursor reading: normalized position and pressed-button mask (1 left, 2 right, 4 middle).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PointerReading {
    pub x: f64,
    pub y: f64,
    pub buttons: u8,
}

#[cfg(windows)]
pub fn read_pointer(bounds: PointerBounds) -> Option<PointerReading> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let mut point = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
    // SAFETY: GetCursorPos only writes the POINT we pass; the pointer is valid for the call.
    let ok = unsafe { GetCursorPos(&mut point) };
    if ok == 0 {
        return None;
    }

    let mut buttons = 0u8;
    // SAFETY: GetAsyncKeyState takes a virtual-key code and has no pointer arguments.
    if unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } < 0 {
        buttons |= 1;
    }
    if unsafe { GetAsyncKeyState(VK_RBUTTON as i32) } < 0 {
        buttons |= 2;
    }
    if unsafe { GetAsyncKeyState(VK_MBUTTON as i32) } < 0 {
        buttons |= 4;
    }

    let x = (f64::from(point.x) - f64::from(bounds.x)) / f64::from(bounds.width);
    let y = (f64::from(point.y) - f64::from(bounds.y)) / f64::from(bounds.height);
    Some(PointerReading {
        x: x.clamp(0.0, 1.0),
        y: y.clamp(0.0, 1.0),
        buttons,
    })
}

#[cfg(not(windows))]
pub fn read_pointer(_bounds: PointerBounds) -> Option<PointerReading> {
    None
}

/// Sample the pointer about every 16 ms and emit normalized cursor samples until stopped.
/// The sampler owns its own clock; the first sample is relative to the sampler start.
pub fn spawn_sampler<F>(
    bounds: PointerBounds,
    stop: Arc<AtomicBool>,
    mut on_sample: F,
) -> JoinHandle<()>
where
    F: FnMut(CursorSample) + Send + 'static,
{
    thread::spawn(move || {
        let started = Instant::now();
        let mut last: Option<PointerReading> = None;
        let mut last_emit = Instant::now();
        while !stop.load(Ordering::Relaxed) {
            if let Some(reading) = read_pointer(bounds) {
                let moved = last
                    .map(|prev| {
                        (prev.x - reading.x).abs() > 0.0005
                            || (prev.y - reading.y).abs() > 0.0005
                    })
                    .unwrap_or(true);
                let changed = last
                    .map(|prev| prev.buttons != reading.buttons)
                    .unwrap_or(true);
                if moved || changed || last_emit.elapsed() >= Duration::from_millis(500) {
                    on_sample(
                        CursorSample::new(
                            started.elapsed().as_millis() as u64,
                            reading.x,
                            reading.y,
                        )
                        .with_buttons(reading.buttons),
                    );
                    last_emit = Instant::now();
                }
                last = Some(reading);
            }
            thread::sleep(Duration::from_millis(16));
        }
    })
}
