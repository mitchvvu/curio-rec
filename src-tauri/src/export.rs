use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde_json::json;

use curiorec_capture::{RecordingMeta, render::render_export_frames};

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportStatus {
    pub active: bool,
    pub progress: f32,
    pub message: String,
    pub output_path: Option<String>,
    pub error: Option<String>,
}

pub type SharedExport = Arc<Mutex<ExportStatus>>;

pub fn shared() -> SharedExport {
    Arc::new(Mutex::new(ExportStatus::default()))
}

fn update(shared: &SharedExport, change: impl FnOnce(&mut ExportStatus)) {
    let mut state = shared.lock().unwrap_or_else(|e| e.into_inner());
    change(&mut state);
}

pub fn start(
    meta: RecordingMeta,
    recording_dir: PathBuf,
    format: String,
    include_effects: bool,
    burn_subtitles: bool,
    shared: SharedExport,
) -> Result<(), String> {
    if shared.lock().unwrap_or_else(|e| e.into_inner()).active {
        return Err("an export is already running".into());
    }
    update(&shared, |state| {
        *state = ExportStatus {
            active: true,
            progress: 0.0,
            message: "Preparing export…".into(),
            output_path: None,
            error: None,
        };
    });
    std::thread::spawn(move || {
        let result = run(
            &meta,
            &recording_dir,
            &format,
            include_effects,
            burn_subtitles,
            &shared,
        );
        match result {
            Ok(path) => update(&shared, |state| {
                state.active = false;
                state.progress = 100.0;
                state.message = "Export finished".into();
                state.output_path = Some(path.to_string_lossy().to_string());
            }),
            Err(error) => update(&shared, |state| {
                state.active = false;
                state.message = "Export failed".into();
                state.error = Some(error);
            }),
        }
    });
    Ok(())
}

fn run(
    meta: &RecordingMeta,
    recording_dir: &Path,
    format: &str,
    include_effects: bool,
    burn_subtitles: bool,
    shared: &SharedExport,
) -> Result<PathBuf, String> {
    let exports_dir = recording_dir.join("exports");
    std::fs::create_dir_all(&exports_dir).map_err(|error| error.to_string())?;
    let base = format!("CurioRec-{}", meta.id);

    match format {
        "fcproj" => {
            if meta.is_video() {
                return Err(
                    "MP4 录制没有帧序列，无法导出 FilmCraft 工程；请改导出 MP4。".into(),
                );
            }
            update(shared, |state| {
                state.message = "Writing FilmCraft project…".into()
            });
            let project = curiorec_adapter::write_project(meta, recording_dir)
                .map_err(|error| error.to_string())?;
            let output = exports_dir.join(format!("{base}.fcproj"));
            std::fs::copy(&project, &output).map_err(|error| error.to_string())?;
            update(shared, |state| state.progress = 100.0);
            Ok(output)
        }
        "otio" => {
            if meta.is_video() {
                return Err(
                    "MP4 录制没有帧序列，无法导出 OTIO 图像序列时间线；请改导出 MP4。".into(),
                );
            }
            update(shared, |state| {
                state.message = "Writing OTIO timeline…".into()
            });
            let output = exports_dir.join(format!("{base}.otio"));
            let body = otio_json(meta, recording_dir)?;
            std::fs::write(
                &output,
                serde_json::to_vec_pretty(&body).map_err(|error| error.to_string())?,
            )
            .map_err(|error| error.to_string())?;
            update(shared, |state| state.progress = 100.0);
            Ok(output)
        }
        "srt" => {
            update(shared, |state| {
                state.message = "Writing SRT subtitles…".into()
            });
            let (trim_start, _) = meta.trim_bounds();
            let body =
                curiorec_capture::srt::format_srt(&meta.subtitles, -(trim_start as i64));
            if body.trim().is_empty() {
                return Err("this recording has no subtitles".into());
            }
            let output = exports_dir.join(format!("{base}.srt"));
            std::fs::write(&output, body).map_err(|error| error.to_string())?;
            update(shared, |state| state.progress = 100.0);
            Ok(output)
        }
        "mp4" | "mov" | "gif" => encode_video(
            meta,
            recording_dir,
            &exports_dir,
            &base,
            format,
            include_effects,
            burn_subtitles,
            shared,
        ),
        _ => Err(format!("unsupported export format `{format}`")),
    }
}

fn encode_video(
    meta: &RecordingMeta,
    recording_dir: &Path,
    exports_dir: &Path,
    base: &str,
    format: &str,
    include_effects: bool,
    burn_subtitles: bool,
    shared: &SharedExport,
) -> Result<PathBuf, String> {
    if meta.is_video() {
        if include_effects {
            // Zoom/cursor rendering still works on frames; extract them for the
            // duration of this export only, then delete them again.
            let frames = extract_video_frames(meta, recording_dir, shared)?;
            let mut with_frames = meta.clone();
            with_frames.frames = frames;
            with_frames.video = None;
            let result = encode_video_frames(
                &with_frames,
                recording_dir,
                exports_dir,
                base,
                format,
                true,
                burn_subtitles,
                shared,
            );
            let _ = std::fs::remove_dir_all(recording_dir.join("frames"));
            return result;
        }
        return encode_video_file(
            meta,
            recording_dir,
            exports_dir,
            base,
            format,
            burn_subtitles,
            shared,
        );
    }
    encode_video_frames(
        meta,
        recording_dir,
        exports_dir,
        base,
        format,
        include_effects,
        burn_subtitles,
        shared,
    )
}

fn encode_video_frames(
    meta: &RecordingMeta,
    recording_dir: &Path,
    exports_dir: &Path,
    base: &str,
    format: &str,
    include_effects: bool,
    burn_subtitles: bool,
    shared: &SharedExport,
) -> Result<PathBuf, String> {
    let (start_frame, end_frame) = meta.frame_range();
    let frame_count = end_frame.saturating_sub(start_frame);
    if frame_count == 0 {
        return Err("the trimmed range has no frames".into());
    }
    let duration_ms = (frame_count as f64 / f64::from(meta.fps.max(1)) * 1000.0).max(1.0);
    let extension = if format == "mov" { "mov" } else { format };
    let output = exports_dir.join(format!("{base}.{extension}"));

    let mut rendered_dir: Option<PathBuf> = None;
    let (pattern, start_number) = if include_effects {
        let dir = exports_dir.join(format!(".render-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        update(shared, |state| {
            state.message = "Rendering zoom and cursor…".into()
        });
        render_export_frames(meta, recording_dir, &dir, true, |done, total| {
            let ratio = done as f32 / total.max(1) as f32;
            update(shared, |state| state.progress = ratio * 80.0);
        })
        .map_err(|error| error.to_string())?;
        rendered_dir = Some(dir.clone());
        (dir.join("frame_%06d.jpg"), start_frame as u32)
    } else {
        (
            recording_dir.join("frames").join("frame_%06d.jpg"),
            start_frame as u32,
        )
    };

    // Burn-in needs timecodes relative to the exported clip. The temporary SRT sits next to the
    // output and is referenced by a plain relative name, which keeps Windows paths out of the
    // ffmpeg filter graph.
    let subtitle_file = if burn_subtitles && !meta.subtitles.is_empty() {
        let (trim_start, _) = meta.trim_bounds();
        let name = "curio-subtitles.srt";
        let body = curiorec_capture::srt::format_srt(&meta.subtitles, -(trim_start as i64));
        std::fs::write(exports_dir.join(name), body).map_err(|error| error.to_string())?;
        Some(name)
    } else {
        None
    };

    update(shared, |state| {
        state.message = "Encoding video…".into();
        state.progress = state.progress.max(80.0);
    });

    let mut command = Command::new("ffmpeg");
    command.current_dir(exports_dir);
    command
        .arg("-y")
        .arg("-loglevel")
        .arg("error")
        .arg("-progress")
        .arg("pipe:1")
        .arg("-nostats");
    command.arg("-framerate").arg(meta.fps.to_string());
    if !include_effects && start_number > 0 {
        command.arg("-start_number").arg(start_number.to_string());
    }
    command.arg("-i").arg(&pattern);
    command.arg("-frames:v").arg(frame_count.to_string());
    let microphone = if format != "gif" {
        meta.microphone
            .as_ref()
            .filter(|capture| recording_dir.join(&capture.file).exists())
    } else {
        None
    };
    if let Some(capture) = microphone {
        let (trim_start, _) = meta.trim_bounds();
        if trim_start > 0 {
            command
                .arg("-ss")
                .arg(format!("{:.3}", trim_start as f64 / 1000.0));
        }
        command.arg("-i").arg(recording_dir.join(&capture.file));
    }
    if format == "gif" {
        let mut filters = format!(
            "fps={},scale=960:-1:flags=lanczos",
            meta.fps.max(1)
        );
        if let Some(name) = subtitle_file {
            filters.push_str(&format!(",subtitles={name}"));
        }
        filters.push_str(",split[a][b];[a]palettegen[p];[b][p]paletteuse");
        command.arg("-vf").arg(filters);
        command.arg("-loop").arg("0");
    } else {
        if let Some(name) = subtitle_file {
            command.arg("-vf").arg(format!("subtitles={name}"));
        }
        command
            .arg("-c:v")
            .arg("libx264")
            .arg("-preset")
            .arg("medium")
            .arg("-crf")
            .arg("20")
            .arg("-pix_fmt")
            .arg("yuv420p")
            .arg("-movflags")
            .arg("+faststart");
        if microphone.is_some() {
            command
                .arg("-map")
                .arg("0:v:0")
                .arg("-map")
                .arg("1:a:0")
                .arg("-c:a")
                .arg("aac")
                .arg("-b:a")
                .arg("160k")
                .arg("-t")
                .arg(format!("{:.3}", duration_ms / 1000.0));
        }
    }
    command.arg(&output);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());

    let result = run_ffmpeg(&mut command, duration_ms, shared);

    if let Some(dir) = rendered_dir {
        let _ = std::fs::remove_dir_all(dir);
    }
    if let Some(name) = subtitle_file {
        let _ = std::fs::remove_file(exports_dir.join(name));
    }
    result?;
    Ok(output)
}

/// Encode straight from the native screen movie: trim, subtitles and the
/// microphone track, no intermediate frames.
fn encode_video_file(
    meta: &RecordingMeta,
    recording_dir: &Path,
    exports_dir: &Path,
    base: &str,
    format: &str,
    burn_subtitles: bool,
    shared: &SharedExport,
) -> Result<PathBuf, String> {
    let video = meta
        .video
        .as_deref()
        .ok_or_else(|| "this recording has no video file".to_string())?;
    let source = recording_dir.join(video);
    if !source.exists() {
        return Err(format!("the screen video is missing: {}", source.display()));
    }
    let (trim_start, trim_end) = meta.trim_bounds();
    let duration_ms = trim_end.saturating_sub(trim_start).max(1);
    let extension = if format == "mov" { "mov" } else { format };
    let output = exports_dir.join(format!("{base}.{extension}"));

    let subtitle_file = if burn_subtitles && !meta.subtitles.is_empty() {
        let name = "curio-subtitles.srt";
        let body = curiorec_capture::srt::format_srt(&meta.subtitles, -(trim_start as i64));
        std::fs::write(exports_dir.join(name), body).map_err(|error| error.to_string())?;
        Some(name)
    } else {
        None
    };

    update(shared, |state| {
        state.message = "Encoding video…".into();
        state.progress = state.progress.max(10.0);
    });

    let mut command = Command::new("ffmpeg");
    command.current_dir(exports_dir);
    command
        .arg("-y")
        .arg("-loglevel")
        .arg("error")
        .arg("-progress")
        .arg("pipe:1")
        .arg("-nostats")
        .args(["-ss", &format!("{:.3}", trim_start as f64 / 1000.0)])
        .arg("-i")
        .arg(&source);

    let microphone = if format != "gif" {
        meta.microphone
            .as_ref()
            .filter(|capture| recording_dir.join(&capture.file).exists())
    } else {
        None
    };
    if let Some(capture) = microphone {
        command.arg("-i").arg(recording_dir.join(&capture.file));
    }
    // Output option, so it must come after every input.
    command
        .args(["-t", &format!("{:.3}", duration_ms as f64 / 1000.0)]);

    if format == "gif" {
        let mut filters = format!("fps={},scale=960:-1:flags=lanczos", meta.fps.max(1));
        if let Some(name) = subtitle_file {
            filters.push_str(&format!(",subtitles={name}"));
        }
        filters.push_str(",split[a][b];[a]palettegen[p];[b][p]paletteuse");
        command.arg("-vf").arg(filters);
        command.arg("-loop").arg("0");
    } else {
        if let Some(name) = subtitle_file {
            command.arg("-vf").arg(format!("subtitles={name}"));
        }
        command
            .arg("-c:v")
            .arg("libx264")
            .arg("-preset")
            .arg("medium")
            .arg("-crf")
            .arg("20")
            .arg("-pix_fmt")
            .arg("yuv420p")
            .arg("-movflags")
            .arg("+faststart");
        if microphone.is_some() {
            command
                .arg("-map")
                .arg("0:v:0")
                .arg("-map")
                .arg("1:a:0")
                .arg("-c:a")
                .arg("aac")
                .arg("-b:a")
                .arg("160k");
        }
    }
    command.arg(&output);
    command.stdout(Stdio::piped()).stderr(Stdio::piped());

    let result = run_ffmpeg(&mut command, duration_ms as f64, shared);
    if let Some(name) = subtitle_file {
        let _ = std::fs::remove_file(exports_dir.join(name));
    }
    result?;
    Ok(output)
}

fn run_ffmpeg(
    command: &mut Command,
    duration_ms: f64,
    shared: &SharedExport,
) -> Result<(), String> {
    let mut child = command.spawn().map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            "ffmpeg was not found in PATH; install ffmpeg to export video".to_string()
        } else {
            error.to_string()
        }
    })?;

    if let Some(stdout) = child.stdout.take() {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if let Some(value) = line.strip_prefix("out_time_ms=") {
                if let Ok(micros) = value.trim().parse::<f64>() {
                    let ratio = (micros / 1000.0 / duration_ms).clamp(0.0, 1.0) as f32;
                    update(shared, |state| state.progress = 80.0 + ratio * 19.0);
                }
            }
        }
    }
    let status = child.wait().map_err(|error| error.to_string())?;
    let mut stderr = String::new();
    if let Some(mut stream) = child.stderr.take() {
        use std::io::Read;
        let _ = stream.read_to_string(&mut stderr);
    }
    if !status.success() {
        return Err(format!(
            "ffmpeg failed: {}",
            stderr.trim().lines().last().unwrap_or("unknown error")
        ));
    }
    update(shared, |state| state.progress = 100.0);
    Ok(())
}

/// Decode the movie back into a temporary JPEG sequence for zoom/cursor
/// rendering. Removed as soon as the export finishes.
fn extract_video_frames(
    meta: &RecordingMeta,
    recording_dir: &Path,
    shared: &SharedExport,
) -> Result<Vec<curiorec_capture::CapturedFrame>, String> {
    let video = meta
        .video
        .as_deref()
        .ok_or_else(|| "this recording has no video file".to_string())?;
    let source = recording_dir.join(video);
    let frames_dir = recording_dir.join("frames");
    let _ = std::fs::remove_dir_all(&frames_dir);
    std::fs::create_dir_all(&frames_dir).map_err(|error| error.to_string())?;
    update(shared, |state| {
        state.message = "Preparing frames for effects…".into();
        state.progress = 2.0;
    });

    let mut command = Command::new("ffmpeg");
    command
        .arg("-y")
        .arg("-loglevel")
        .arg("error")
        .arg("-i")
        .arg(&source)
        .args(["-vf", &format!("fps={}", meta.fps.max(1))])
        .args(["-q:v", "4", "-start_number", "0"])
        .arg(frames_dir.join("frame_%06d.jpg"));
    let status = command
        .status()
        .map_err(|error| format!("ffmpeg could not extract frames: {error}"))?;
    if !status.success() {
        return Err("ffmpeg could not extract frames from the recording".into());
    }

    let fps = meta.fps.max(1) as f64;
    let mut frames = Vec::new();
    for entry in std::fs::read_dir(&frames_dir)
        .map_err(|error| error.to_string())?
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(number) = name
            .strip_prefix("frame_")
            .and_then(|rest| rest.strip_suffix(".jpg"))
            .and_then(|digits| digits.parse::<u32>().ok())
        else {
            continue;
        };
        frames.push(curiorec_capture::CapturedFrame {
            index: number,
            t_ms: ((f64::from(number) * 1000.0) / fps).round() as u64,
            file: name,
        });
    }
    frames.sort_by_key(|frame| frame.index);
    if frames.is_empty() {
        return Err("the recording produced no frames".into());
    }
    Ok(frames)
}

fn otio_json(meta: &RecordingMeta, recording_dir: &Path) -> Result<serde_json::Value, String> {
    let (start_frame, end_frame) = meta.frame_range();
    let frame_count = end_frame.saturating_sub(start_frame).max(1);
    let (trim_start, _) = meta.trim_bounds();
    let rate = meta.fps.max(1);
    let target = format!(
        "{}/",
        path_url(&recording_dir_join(recording_dir, "frames"))
    );
    let markers: Vec<serde_json::Value> = curiorec_adapter::zoom_segments(meta)
        .into_iter()
        .filter_map(|segment| {
            let start = segment.start_ms.saturating_sub(trim_start);
            Some(json!({
                "OTIO_SCHEMA": "Marker.2",
                "name": format!("Zoom {:.2}x", segment.zoom),
                "color": "ORANGE",
                "marked_range": {
                    "OTIO_SCHEMA": "TimeRange.1",
                    "start_time": {"OTIO_SCHEMA": "RationalTime.1", "rate": rate, "value": (start as f64 / 1000.0 * f64::from(rate))},
                    "duration": {"OTIO_SCHEMA": "RationalTime.1", "rate": rate, "value": 0.0}
                },
                "metadata": {"curiorec": {"centerX": segment.center_x, "centerY": segment.center_y, "zoom": segment.zoom}}
            }))
        })
        .collect();

    Ok(json!({
        "OTIO_SCHEMA": "Timeline.1",
        "name": meta.title,
        "global_start_time": {"OTIO_SCHEMA": "RationalTime.1", "rate": rate, "value": 0.0},
        "metadata": {"curiorec": {"recording": meta.id, "trim": meta.trim}},
        "tracks": {
            "OTIO_SCHEMA": "Stack.1",
            "name": "CurioRec",
            "children": [{
                "OTIO_SCHEMA": "Track.1",
                "name": "Video",
                "kind": "Video",
                "children": [{
                    "OTIO_SCHEMA": "Clip.1",
                    "name": meta.title,
                    "source_range": {
                        "OTIO_SCHEMA": "TimeRange.1",
                        "start_time": {"OTIO_SCHEMA": "RationalTime.1", "rate": rate, "value": start_frame as f64},
                        "duration": {"OTIO_SCHEMA": "RationalTime.1", "rate": rate, "value": frame_count as f64}
                    },
                    "media_reference": {
                        "OTIO_SCHEMA": "ImageSequenceReference.1",
                        "target_url": target,
                        "name_prefix": "frame_",
                        "name_suffix": ".jpg",
                        "start_frame": start_frame as u32,
                        "frame_step": 1,
                        "rate": rate,
                        "frame_zero_padding": 6,
                        "missing_frame_policy": "error",
                        "available_range": {
                            "OTIO_SCHEMA": "TimeRange.1",
                            "start_time": {"OTIO_SCHEMA": "RationalTime.1", "rate": rate, "value": start_frame as f64},
                            "duration": {"OTIO_SCHEMA": "RationalTime.1", "rate": rate, "value": frame_count as f64}
                        }
                    },
                    "markers": markers
                }]
            }]
        }
    }))
}

fn recording_dir_join(base: &Path, part: &str) -> PathBuf {
    base.join(part)
}

fn path_url(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let encoded = text.replace(' ', "%20");
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}
