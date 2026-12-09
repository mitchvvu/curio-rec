//! Record the primary monitor plus system audio for a few seconds with the native backend.
//!
//! ```text
//! cargo run --example record_native -p curiorec-capture
//! ```
//!
//! Output lands in `%TEMP%/curiorec-native-example`; inspect `screen.mp4`, `system_audio.wav`
//! and `meta.json` there. This is a smoke test for the platform capture path (WGC + WASAPI on
//! Windows, ScreenCaptureKit on macOS), not a unit test.

use std::time::Duration;

use curiorec_capture::{NativeSession, RecordingConfig};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::current_dir()?
        .join("target")
        .join("curiorec-native-example");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;

    let sources = curiorec_capture::sources::list_sources(true, false)?;
    let monitor = sources
        .iter()
        .find(|source| source.is_primary)
        .or_else(|| {
            sources
                .iter()
                .find(|source| source.kind == curiorec_capture::SourceKind::Monitor)
        })
        .ok_or("no monitor is available")?;
    println!("capturing {} ({})", monitor.title, monitor.id);

    let mut config = RecordingConfig::new(monitor.id.clone(), &dir);
    config.fps = 30;
    config.capture_cursor = true;
    config.system_audio = true;
    let opening = std::time::Instant::now();
    let session = NativeSession::start(config)?;
    println!("session ready in {:?}", opening.elapsed());
    println!("recording for 3 seconds…");
    std::thread::sleep(Duration::from_secs(3));
    let meta = session.stop()?;

    println!(
        "video: {} ({}x{} @ {} fps, {} ms, {} frames)",
        meta.video.as_deref().unwrap_or("-"),
        meta.width,
        meta.height,
        meta.fps,
        meta.duration_ms,
        meta.frames.len()
    );
    println!("cursor samples: {}", meta.cursor.len());
    match &meta.system_audio {
        Some(audio) => println!(
            "system audio: {} ({:.1} s, {} Hz, {} ch)",
            audio.file,
            audio.duration_ms as f64 / 1000.0,
            audio.sample_rate,
            audio.channels
        ),
        None => println!("system audio: none"),
    }
    println!("recording dir: {}", dir.display());
    Ok(())
}
