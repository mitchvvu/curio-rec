//! Diagnostic: find out which part of the native recording start fails.

use std::time::Duration;

fn main() {
    let dir = std::env::current_dir()
        .unwrap()
        .join("target")
        .join("curiorec-probe");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let sources = curiorec_capture::sources::list_sources(true, false).unwrap();
    let monitor = sources
        .iter()
        .find(|source| source.is_primary)
        .or_else(|| {
            sources
                .iter()
                .find(|source| source.kind == curiorec_capture::SourceKind::Monitor)
        })
        .unwrap();
    println!("monitor: {} {}", monitor.id, monitor.title);

    match curiorec_capture::VideoCapture::start(monitor, 30) {
        Ok((capture, first)) => {
            println!(
                "video capture ok: {}x{} ({} bytes)",
                first.width,
                first.height,
                first.data.len()
            );
            drop(capture);
        }
        Err(error) => println!("video capture failed: {error:?} / {error}"),
    }

    match curiorec_capture::SystemAudioRecorder::start(&dir, std::time::Instant::now()) {
        Ok(audio) => {
            std::thread::sleep(Duration::from_millis(600));
            match audio.stop() {
                Some(capture) => println!(
                    "system audio ok: {} {} Hz {} ch {} ms",
                    capture.file, capture.sample_rate, capture.channels, capture.duration_ms
                ),
                None => println!("system audio: no data"),
            }
        }
        Err(error) => println!("system audio failed: {error:?} / {error}"),
    }

    match std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
    {
        Ok(output) => println!("ffmpeg spawn ok: {}", output.status),
        Err(error) => println!("ffmpeg spawn failed: {error}"),
    }

    // Window capture goes through the same platform backend; where WGC cannot run in this session
    // this also exercises the GDI fallback.
    if let Some(window) = sources
        .iter()
        .filter(|source| source.kind == curiorec_capture::SourceKind::Window)
        .max_by_key(|source| source.width * source.height)
    {
        println!(
            "window: {} {}x{}",
            window.title, window.width, window.height
        );
        match curiorec_capture::VideoCapture::start(window, 10) {
            Ok((capture, first)) => {
                let started = std::time::Instant::now();
                let mut frames = 1;
                while started.elapsed() < Duration::from_millis(800) {
                    if capture.recv_timeout(Duration::from_millis(120)).is_some() {
                        frames += 1;
                    }
                }
                println!(
                    "window capture ok: {}x{} ({} bytes), {frames} frames",
                    first.width,
                    first.height,
                    first.data.len()
                );
                drop(capture);
            }
            Err(error) => println!("window capture failed: {error:?} / {error}"),
        }
    }
}
