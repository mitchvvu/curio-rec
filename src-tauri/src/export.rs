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
    /// Notes the exporter wants to surface (for example interchange warnings).
    pub notes: Vec<String>,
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
            notes: Vec::new(),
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
        "xml" => {
            update(shared, |state| {
                state.message = "Writing Final Cut Pro 7 XML…".into()
            });
            let exported = curiorec_adapter::export_fcp7(meta, recording_dir)
                .map_err(|error| error.to_string())?;
            let output = exports_dir.join(format!("{base}.xml"));
            std::fs::write(&output, exported.bytes).map_err(|error| error.to_string())?;
            update(shared, |state| {
                state.progress = 100.0;
                state.notes = exported.warnings;
            });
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
            let body = curiorec_capture::srt::format_srt(&meta.subtitles, -(trim_start as i64));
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

#[allow(
    clippy::too_many_arguments,
    reason = "internal encoder stage; grouping the arguments would only add a struct"
)]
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

#[allow(
    clippy::too_many_arguments,
    reason = "internal encoder stage; grouping the arguments would only add a struct"
)]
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
    let audio = audio_inputs(meta, recording_dir, format);
    for input in &audio {
        command.arg("-i").arg(&input.path);
    }
    // Output option, so it must come after every input.
    command.args(["-t", &format!("{:.3}", duration_ms / 1000.0)]);

    if format == "gif" {
        let mut filters = format!("fps={},scale=960:-1:flags=lanczos", meta.fps.max(1));
        if let Some(name) = subtitle_file {
            filters.push_str(&format!(",subtitles={name}"));
        }
        filters.push_str(",split[a][b];[a]palettegen[p];[b][p]paletteuse");
        command.arg("-vf").arg(filters);
        command.arg("-loop").arg("0");
    } else {
        let mut graph = String::new();
        if let Some(name) = subtitle_file {
            push_chain(&mut graph, &format!("[0:v]subtitles={name}[vout]"));
        }
        let audio_label = audio_graph(&mut graph, &audio);
        if !graph.is_empty() {
            command.arg("-filter_complex").arg(&graph);
        }
        if subtitle_file.is_some() {
            command.args(["-map", "[vout]"]);
        } else {
            command.args(["-map", "0:v:0"]);
        }
        if let Some(label) = audio_label {
            command.args(["-map", &format!("[{label}]")]);
            command.args(["-c:a", "aac", "-b:a", "160k"]);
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

    let audio = audio_inputs(meta, recording_dir, format);
    for input in &audio {
        command.arg("-i").arg(&input.path);
    }
    // Output option, so it must come after every input.
    command.args(["-t", &format!("{:.3}", duration_ms as f64 / 1000.0)]);

    if format == "gif" {
        let mut filters = format!("fps={},scale=960:-1:flags=lanczos", meta.fps.max(1));
        if let Some(name) = subtitle_file {
            filters.push_str(&format!(",subtitles={name}"));
        }
        filters.push_str(",split[a][b];[a]palettegen[p];[b][p]paletteuse");
        command.arg("-vf").arg(filters);
        command.arg("-loop").arg("0");
    } else {
        let mut graph = String::new();
        if let Some(name) = subtitle_file {
            push_chain(&mut graph, &format!("[0:v]subtitles={name}[vout]"));
        }
        let audio_label = audio_graph(&mut graph, &audio);
        if !graph.is_empty() {
            command.arg("-filter_complex").arg(&graph);
        }
        if subtitle_file.is_some() {
            command.args(["-map", "[vout]"]);
        } else {
            command.args(["-map", "0:v:0"]);
        }
        if let Some(label) = audio_label {
            command.args(["-map", &format!("[{label}]")]);
            command.args(["-c:a", "aac", "-b:a", "160k"]);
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
            if let Some(value) = line.strip_prefix("out_time_ms=")
                && let Ok(micros) = value.trim().parse::<f64>()
            {
                let ratio = (micros / 1000.0 / duration_ms).clamp(0.0, 1.0) as f32;
                update(shared, |state| state.progress = 80.0 + ratio * 19.0);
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
        .map(|segment| {
            let start = segment.start_ms.saturating_sub(trim_start);
            json!({
                "OTIO_SCHEMA": "Marker.2",
                "name": format!("Zoom {:.2}x", segment.zoom),
                "color": "ORANGE",
                "marked_range": {
                    "OTIO_SCHEMA": "TimeRange.1",
                    "start_time": {"OTIO_SCHEMA": "RationalTime.1", "rate": rate, "value": (start as f64 / 1000.0 * f64::from(rate))},
                    "duration": {"OTIO_SCHEMA": "RationalTime.1", "rate": rate, "value": 0.0}
                },
                "metadata": {"curiorec": {"centerX": segment.center_x, "centerY": segment.center_y, "zoom": segment.zoom}}
            })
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

/// One audio file that should end up in the exported mix.
struct AudioInput {
    path: PathBuf,
    /// Where to start reading the file so the trim's in-point lines up with the picture.
    source_in_ms: u64,
    /// How long the track waits before it starts on the timeline.
    delay_ms: u64,
}

/// The microphone and system-audio tracks that exist on disk, in input order (1, 2, …).
fn audio_inputs(meta: &RecordingMeta, recording_dir: &Path, format: &str) -> Vec<AudioInput> {
    if format == "gif" {
        return Vec::new();
    }
    let (trim_start, _) = meta.trim_bounds();
    let mut inputs = Vec::new();
    if let Some(capture) = meta
        .microphone
        .as_ref()
        .filter(|capture| recording_dir.join(&capture.file).exists())
    {
        let (source_in_ms, delay_ms) =
            audio_window(meta.video_offset_ms, trim_start, capture.offset_ms);
        inputs.push(AudioInput {
            path: recording_dir.join(&capture.file),
            source_in_ms,
            delay_ms,
        });
    }
    if let Some(capture) = meta
        .system_audio
        .as_ref()
        .filter(|capture| recording_dir.join(&capture.file).exists())
    {
        let (source_in_ms, delay_ms) =
            audio_window(meta.video_offset_ms, trim_start, capture.offset_ms);
        inputs.push(AudioInput {
            path: recording_dir.join(&capture.file),
            source_in_ms,
            delay_ms,
        });
    }
    inputs
}

/// Split the distance between a track that started at `capture_offset_ms` and the export's start
/// (the first video frame plus the trim) into a media in-point and a timeline delay. All three times
/// are relative to the session start.
fn audio_window(video_offset_ms: u64, trim_start_ms: u64, capture_offset_ms: u64) -> (u64, u64) {
    let target_ms = video_offset_ms.saturating_add(trim_start_ms);
    if target_ms >= capture_offset_ms {
        (target_ms - capture_offset_ms, 0)
    } else {
        (0, capture_offset_ms - target_ms)
    }
}

fn push_chain(graph: &mut String, chain: &str) {
    if !graph.is_empty() {
        graph.push(';');
    }
    graph.push_str(chain);
}

/// Build the audio part of the ffmpeg filter graph and return the label to map.
///
/// Each track is trimmed to the recording's visible range and delayed to its own offset, then all
/// tracks are mixed. `normalize=0` keeps the original levels instead of lowering both tracks.
fn audio_graph(graph: &mut String, inputs: &[AudioInput]) -> Option<String> {
    if inputs.is_empty() {
        return None;
    }
    for (index, input) in inputs.iter().enumerate() {
        let stream = index + 1;
        let start = input.source_in_ms as f64 / 1000.0;
        let chain = if input.delay_ms > 0 {
            format!(
                "[{stream}:a]atrim=start={start:.3},asetpts=PTS-STARTPTS,adelay={delay}|{delay}[a{index}]",
                delay = input.delay_ms
            )
        } else {
            format!("[{stream}:a]atrim=start={start:.3},asetpts=PTS-STARTPTS[a{index}]")
        };
        push_chain(graph, &chain);
    }
    if inputs.len() == 1 {
        return Some("a0".into());
    }
    let mut mix = String::new();
    for index in 0..inputs.len() {
        mix.push_str(&format!("[a{index}]"));
    }
    mix.push_str(&format!(
        "amix=inputs={}:duration=longest:normalize=0[aout]",
        inputs.len()
    ));
    push_chain(graph, &mix);
    Some("aout".into())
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

#[cfg(test)]
mod tests {
    use super::*;
    use curiorec_capture::{CaptureSource, SourceKind};
    use curiorec_effects::{AutoZoomConfig, CursorOverlayConfig, CursorSample};

    fn scratch(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../target/test-tmp")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn movie_meta() -> RecordingMeta {
        RecordingMeta {
            id: "xml-test".into(),
            title: "XML test".into(),
            source: CaptureSource {
                id: "monitor:1".into(),
                kind: SourceKind::Monitor,
                title: "Display".into(),
                app_name: None,
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                is_primary: true,
                thumbnail: None,
            },
            width: 1920,
            height: 1080,
            fps: 30,
            started_at: "2026-01-01T00:00:00Z".into(),
            duration_ms: 4_000,
            video_offset_ms: 0,
            video: Some("screen.mp4".into()),
            frames: Vec::new(),
            cursor: vec![
                CursorSample::new(0, 0.2, 0.2),
                CursorSample::new(400, 0.2, 0.2).with_buttons(1),
                CursorSample::new(900, 0.21, 0.2),
                CursorSample::new(1_400, 0.2, 0.2),
            ],
            auto_zoom: AutoZoomConfig::default(),
            cursor_overlay: CursorOverlayConfig::default(),
            camera: None,
            microphone: None,
            system_audio: None,
            camera_overlay: Default::default(),
            background: Default::default(),
            subtitles: Vec::new(),
            trim: None,
            zoom_segments: None,
            project_path: None,
        }
    }

    #[test]
    fn xml_export_writes_an_xmeml_document() {
        let dir = scratch("curiorec-export-xml");
        std::fs::write(dir.join("screen.mp4"), b"not a real movie").unwrap();
        let shared = shared();
        let path = run(&movie_meta(), &dir, "xml", false, false, &shared).unwrap();
        assert_eq!(
            path.extension().and_then(|value| value.to_str()),
            Some("xml")
        );
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("<xmeml"));
        assert!(text.contains("Basic Motion"));
        let status = shared.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert!(!status.active);
        assert_eq!(status.progress, 100.0);
        assert!(status.error.is_none());
    }

    #[test]
    fn mixes_audio_tracks_with_offsets() {
        let inputs = vec![
            AudioInput {
                path: "mic.wav".into(),
                source_in_ms: 500,
                delay_ms: 0,
            },
            AudioInput {
                path: "system.wav".into(),
                source_in_ms: 500,
                delay_ms: 250,
            },
        ];
        let mut graph = String::from("[0:v]subtitles=captions.srt[vout]");
        let label = audio_graph(&mut graph, &inputs);
        assert_eq!(label.as_deref(), Some("aout"));
        assert!(graph.contains("[0:v]subtitles=captions.srt[vout];[1:a]atrim=start=0.500"));
        assert!(graph.contains("adelay=250|250[a1]"));
        assert!(graph.contains("[a0][a1]amix=inputs=2"));
        assert!(graph.contains("normalize=0"));
    }

    #[test]
    fn a_single_audio_track_needs_no_mix() {
        let inputs = vec![AudioInput {
            path: "mic.wav".into(),
            source_in_ms: 0,
            delay_ms: 0,
        }];
        let mut graph = String::new();
        let label = audio_graph(&mut graph, &inputs);
        assert_eq!(label.as_deref(), Some("a0"));
        assert_eq!(graph, "[1:a]atrim=start=0.000,asetpts=PTS-STARTPTS[a0]");
        assert!(!graph.contains("amix"));
    }

    #[test]
    fn audio_window_splits_trim_and_capture_offset() {
        // The video starts at 0, the track began 800 ms in, the export starts at 2 s.
        assert_eq!(audio_window(0, 2_000, 800), (1_200, 0));
        // The export starts before the track did: the track waits.
        assert_eq!(audio_window(0, 0, 800), (0, 800));
        assert_eq!(audio_window(0, 800, 800), (0, 0));
        // The track began at the session start but the video only at 1.3 s: skip the pre-roll.
        assert_eq!(audio_window(1_300, 0, 0), (1_300, 0));
        // The track started after the video, so it waits by the difference.
        assert_eq!(audio_window(1_300, 0, 1_500), (0, 200));
    }

    #[test]
    fn silence_for_an_empty_list() {
        let mut graph = String::new();
        assert!(audio_graph(&mut graph, &[]).is_none());
        assert!(graph.is_empty());
    }
}
