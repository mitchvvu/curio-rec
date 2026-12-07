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
    let output_result = child.wait().map_err(|error| error.to_string())?;
    let mut stderr = String::new();
    if let Some(mut stream) = child.stderr.take() {
        use std::io::Read;
        let _ = stream.read_to_string(&mut stderr);
    }
    if let Some(dir) = rendered_dir {
        let _ = std::fs::remove_dir_all(dir);
    }
    if let Some(name) = subtitle_file {
        let _ = std::fs::remove_file(exports_dir.join(name));
    }
    if !output_result.success() {
        return Err(format!(
            "ffmpeg failed: {}",
            stderr.trim().lines().last().unwrap_or("unknown error")
        ));
    }
    update(shared, |state| state.progress = 100.0);
    Ok(output)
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
