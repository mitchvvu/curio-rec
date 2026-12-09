//! Minimal validation for the native recording path: list monitors, record one
//! straight to an MP4/WebM file, and print the result. No UI, no frame sequence.
//!
//! cargo run -p curiorec-capture --example record_mp4 -- [monitor_index] [seconds] [output]

use std::{thread, time::Duration};

use curiorec_capture::{VideoFileConfig, VideoFileRecorder, sources::list_sources};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let index: usize = args
        .next()
        .map(|value| value.parse())
        .transpose()?
        .unwrap_or(0);
    let seconds: u64 = args
        .next()
        .map(|value| value.parse())
        .transpose()?
        .unwrap_or(10);
    let output = args.next().unwrap_or_else(|| "native-test.mp4".to_string());

    let sources = list_sources(false, false)?;
    if sources.is_empty() {
        return Err("no monitors were found".into());
    }
    for (position, source) in sources.iter().enumerate() {
        println!(
            "[{position}] {}  {}x{}  {}{}",
            source.id,
            source.width,
            source.height,
            source.title,
            if source.is_primary { " (primary)" } else { "" }
        );
    }

    let source = sources.get(index).ok_or("monitor index is out of range")?;
    let mut config = VideoFileConfig::new(source.id.clone(), &output);
    config.fps = 30;
    println!("recording {} for {seconds}s -> {output}", source.id);

    let recorder = VideoFileRecorder::start(config)?;
    for _ in 0..seconds {
        thread::sleep(Duration::from_secs(1));
        let status = recorder.status();
        println!("  {} ms, {} frames", status.elapsed_ms, status.frame_count);
    }

    let file = recorder.stop()?;
    let bytes = std::fs::metadata(&file.path)?.len();
    println!(
        "done: {} ({}x{} @{}fps, {} ms, {} frames, {} bytes)",
        file.path, file.width, file.height, file.fps, file.duration_ms, file.frames, bytes
    );
    Ok(())
}
