//! The bridge between a CurioRec recording and the upstream FilmCraft document model.
//!
//! A recording becomes a native `.fcproj` project: one image-sequence media item, one sequence
//! with a single video track, and the automatic zoom converted to real Motion keyframes, so the
//! file opens and plays in upstream FilmCraft without a CurioRec-specific renderer. Cursor data
//! and the CurioRec effect settings stay in `meta.json` beside the project and in the media item
//! metadata for round-tripping.

use std::path::{Path, PathBuf};

use filmcraft_color::ColorInfo;
use filmcraft_geom::Vec2;
use filmcraft_media::{AudioStreamInfo, MediaInfo, MediaKind, VideoStreamInfo};
use filmcraft_project::{
    Interpolation, ItemKind, Label, Mask, MaskMode, MaskPath, MediaClip, MediaRef, ParamValue,
    Project, SequenceSettings, TrackItem, TrackKind,
};
use filmcraft_time::{FrameRate, TICKS_PER_SECOND, Tick, TimeRange};
use serde_json::json;
use thiserror::Error;

use curiorec_capture::{CameraCapture, MicrophoneCapture, RecordingMeta, RecordingSummary};
use curiorec_effects::{
    AutoZoomConfig, BackgroundConfig, BackgroundMode, CameraCorner, CameraOverlayConfig,
    CameraShape, CursorOverlayConfig, CursorSample, ZoomSegment, camera_at_with_cursor,
    plan_zoom_segments_with_duration,
};

#[derive(Debug, Error)]
pub enum AdapterError {
    #[error("recording has no frames")]
    EmptyRecording,
    #[error("project serialization failed: {0}")]
    Format(String),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("image error: {0}")]
    Image(#[from] image::ImageError),
}

pub type Result<T> = std::result::Result<T, AdapterError>;

/// Build the in-memory FilmCraft project for a recording.
///
/// The screen is one image-sequence clip. Optional background and webcam clips become real video
/// tracks (bottom → top: background, screen, webcam). Cursor following is baked into dense Motion
/// position/scale keyframes; the cursor track and CurioRec-only settings are attached as media item
/// metadata and stay in `meta.json` beside the project.
pub fn build_project(meta: &RecordingMeta, recording_dir: &Path) -> Result<Project> {
    let (start_frame, end_frame) = meta.frame_range();
    let first = meta
        .frames
        .get(start_frame)
        .ok_or(AdapterError::EmptyRecording)?;
    let rate = frame_rate(meta.fps);
    let frame_count = (end_frame.saturating_sub(start_frame)).max(1) as i64;
    let duration = rate.tick_of(frame_count);
    let first_frame = recording_dir.join("frames").join(&first.file);
    let (trim_start, trim_end) = meta.trim_bounds();

    let background = meta.background.sane();
    let camera_overlay = meta.camera_overlay.sane();
    let camera = meta.camera.as_ref().filter(|capture| capture.frame_count > 0);
    let background_on = background.enabled;
    let inset = if background_on { background.inset } else { 1.0 };

    let mut project = Project::new(&meta.title);
    project.notes = format!(
        "Recorded with CurioRec ({}). Zoom and cursor following are Motion keyframes; the cursor track, camera and frame styling stay in meta.json beside this project. Visible range: {}–{} ms.",
        meta.id, trim_start, trim_end
    );

    let screen_item = project.add_item(
        &meta.title,
        Label::Forest,
        ItemKind::Media(Box::new(MediaClip {
            media: MediaRef::File {
                path: path_string(&first_frame),
            },
            info: media_info(
                &meta.title,
                MediaKind::ImageSequence,
                duration,
                meta.width,
                meta.height,
                rate,
                "JPEG sequence",
                "Image Sequence",
            ),
            interpret: Default::default(),
            mark_in: None,
            mark_out: None,
            markers: Vec::new(),
            offline: false,
            proxy: None,
            identity: None,
        })),
        None,
    );
    if let Some(item) = project.item_mut(screen_item) {
        item.metadata.insert("CurioRec Recording".into(), meta.id.clone());
        item.metadata.insert(
            "CurioRec Source".into(),
            format!(
                "{} ({}x{} @ {} fps)",
                meta.source.title, meta.width, meta.height, meta.fps
            ),
        );
        item.metadata.insert(
            "CurioRec Auto Zoom".into(),
            serde_json::to_string(&meta.auto_zoom).unwrap_or_default(),
        );
        item.metadata.insert(
            "CurioRec Cursor Overlay".into(),
            serde_json::to_string(&meta.cursor_overlay).unwrap_or_default(),
        );
        item.metadata.insert(
            "CurioRec Cursor Track".into(),
            "meta.json".into(),
        );
        item.metadata.insert(
            "CurioRec Effects".into(),
            "curiorec.json".into(),
        );
        item.metadata.insert(
            "CurioRec Background".into(),
            serde_json::to_string(&background).unwrap_or_default(),
        );
        item.metadata.insert(
            "CurioRec Camera Overlay".into(),
            serde_json::to_string(&camera_overlay).unwrap_or_default(),
        );
        if let Some(capture) = camera {
            item.metadata.insert(
                "CurioRec Camera".into(),
                serde_json::to_string(capture).unwrap_or_default(),
            );
        }
        item.metadata.insert(
            "CurioRec Trim".into(),
            format!("{trim_start}-{trim_end} ms"),
        );
    }

    let background_item = if background_on {
        let path = ensure_background_image(meta, recording_dir, &background)?;
        let item = project.add_item(
            "Background",
            Label::Brown,
            ItemKind::Media(Box::new(MediaClip {
                media: MediaRef::File {
                    path: path_string(&path),
                },
                info: media_info(
                    "Background",
                    MediaKind::Still,
                    duration,
                    meta.width,
                    meta.height,
                    rate,
                    "JPEG still",
                    "Still Image",
                ),
                interpret: Default::default(),
                mark_in: None,
                mark_out: None,
                markers: Vec::new(),
                offline: false,
                proxy: None,
                identity: None,
            })),
            None,
        );
        if let Some(item) = project.item_mut(item) {
            item.metadata.insert(
                "CurioRec Background".into(),
                serde_json::to_string(&background).unwrap_or_default(),
            );
        }
        Some(item)
    } else {
        None
    };

    let camera_item = camera.and_then(|capture| {
        let first_camera = recording_dir
            .join("camera")
            .join("frame_000001.jpg");
        if !first_camera.exists() {
            return None;
        }
        let camera_rate = frame_rate(capture.fps);
        let camera_duration = camera_rate.tick_of(i64::from(capture.frame_count.max(1)));
        let item = project.add_item(
            "Webcam",
            Label::Blue,
            ItemKind::Media(Box::new(MediaClip {
                media: MediaRef::File {
                    path: path_string(&first_camera),
                },
                info: media_info(
                    "Webcam",
                    MediaKind::ImageSequence,
                    camera_duration,
                    capture.width,
                    capture.height,
                    camera_rate,
                    "JPEG sequence",
                    "Image Sequence",
                ),
                interpret: Default::default(),
                mark_in: None,
                mark_out: None,
                markers: Vec::new(),
                offline: false,
                proxy: None,
                identity: None,
            })),
            None,
        );
        if let Some(meta_item) = project.item_mut(item) {
            meta_item.metadata.insert(
                "CurioRec Camera Overlay".into(),
                serde_json::to_string(&camera_overlay).unwrap_or_default(),
            );
            meta_item.metadata.insert(
                "CurioRec Camera".into(),
                serde_json::to_string(capture).unwrap_or_default(),
            );
        }
        Some((item, capture))
    });

    let microphone_item = meta.microphone.as_ref().and_then(|capture| {
        let path = recording_dir.join(&capture.file);
        if !path.exists() {
            return None;
        }
        let item = project.add_item(
            "Microphone",
            Label::Teal,
            ItemKind::Media(Box::new(MediaClip {
                media: MediaRef::File {
                    path: path_string(&path),
                },
                info: audio_media_info(capture),
                interpret: Default::default(),
                mark_in: None,
                mark_out: None,
                markers: Vec::new(),
                offline: false,
                proxy: None,
                identity: None,
            })),
            None,
        );
        if let Some(meta_item) = project.item_mut(item) {
            meta_item.metadata.insert(
                "CurioRec Microphone".into(),
                serde_json::to_string(capture).unwrap_or_default(),
            );
        }
        Some((item, capture))
    });

    let video_tracks = 1 + usize::from(background_on) + usize::from(camera_item.is_some());
    let audio_tracks = usize::from(microphone_item.is_some());
    let settings = SequenceSettings {
        width: meta.width,
        height: meta.height,
        frame_rate: rate,
        preset: "CurioRec Screen Recording".into(),
        sample_rate: 48_000,
        ..Default::default()
    };
    let sequence_item = project.new_sequence(
        &format!("{} - Timeline", meta.title),
        settings.clone(),
        video_tracks,
        audio_tracks,
        None,
    );

    let mut segments = zoom_segments(meta);
    for segment in &mut segments {
        segment.start_ms = segment.start_ms.saturating_sub(trim_start);
        segment.end_ms = segment
            .end_ms
            .saturating_sub(trim_start)
            .min(trim_end.saturating_sub(trim_start));
    }
    segments.retain(|segment| segment.end_ms > segment.start_ms);

    // With a styled background the screen lives in a nested sequence and the main sequence scales
    // that nest to the inset size. This keeps the frame margin visible while the camera zooms,
    // which a single Motion scale on the screen clip cannot express.
    let screen_clip = if background_on {
        let nested_item = project.new_sequence(
            &format!("{} - Screen", meta.title),
            settings,
            1,
            0,
            None,
        );
        let mut clip = project
            .make_track_item(
                screen_item,
                TrackKind::Video,
                Tick::ZERO,
                TimeRange::new(Tick::ZERO, duration),
                rate,
            )
            .ok_or_else(|| AdapterError::Format("cannot create the screen clip".into()))?;
        install_auto_zoom(&mut clip, &segments, meta, duration, trim_start, 1.0);
        if let Some(sequence) = project
            .sequence_mut(nested_item)
            .and_then(|sequence| sequence.video_tracks.first_mut())
        {
            sequence.name = "Screen".into();
            sequence.items.push(clip);
        }
        let mut nest_clip = project
            .make_track_item(
                nested_item,
                TrackKind::Video,
                Tick::ZERO,
                TimeRange::new(Tick::ZERO, duration),
                rate,
            )
            .ok_or_else(|| AdapterError::Format("cannot place the screen sequence".into()))?;
        apply_motion_static(&mut nest_clip, inset, meta.width, meta.height);
        nest_clip
    } else {
        let mut clip = project
            .make_track_item(
                screen_item,
                TrackKind::Video,
                Tick::ZERO,
                TimeRange::new(Tick::ZERO, duration),
                rate,
            )
            .ok_or_else(|| AdapterError::Format("cannot create the timeline clip".into()))?;
        install_auto_zoom(&mut clip, &segments, meta, duration, trim_start, 1.0);
        clip
    };

    let background_clip = background_item.and_then(|item| {
        project.make_track_item(
            item,
            TrackKind::Video,
            Tick::ZERO,
            TimeRange::new(Tick::ZERO, duration),
            rate,
        )
    });

    let camera_clip = camera_item.and_then(|(item, capture)| {
        let mut clip = project.make_track_item(
            item,
            TrackKind::Video,
            Tick::ZERO,
            TimeRange::new(Tick::ZERO, duration),
            rate,
        )?;
        clip.enabled = camera_overlay.enabled;
        let camera_rate = frame_rate(capture.fps);
        clip.frame_hold = Some(camera_rate.tick_of(
            i64::from(capture.frame_count.saturating_sub(1)),
        ));
        apply_camera_overlay(&mut clip, capture, &camera_overlay, meta);
        Some(clip)
    });

    let microphone_clip = microphone_item.and_then(|(item, capture)| {
        let available = ticks_from_ms(capture.duration_ms as i64);
        let source_in = Tick(ticks_from_ms(trim_start as i64).0.min(available.0));
        let remaining = Tick(available.0.saturating_sub(source_in.0));
        if remaining.0 <= 0 {
            return None;
        }
        let length = Tick(duration.0.min(remaining.0));
        let mut clip = project.make_track_item(
            item,
            TrackKind::Audio,
            Tick::ZERO,
            TimeRange::new(Tick::ZERO, length),
            rate,
        )?;
        clip.source_in = source_in;
        clip.duration = length;
        Some(clip)
    });

    if let Some(sequence) = project.sequence_mut(sequence_item) {
        let mut index = 0;
        if let (true, Some(clip)) = (background_on, background_clip) {
            sequence.video_tracks[index].name = "Background".into();
            sequence.video_tracks[index].items.push(clip);
            index += 1;
        }
        sequence.video_tracks[index].name = "Screen".into();
        sequence.video_tracks[index].items.push(screen_clip);
        index += 1;
        if let Some(clip) = camera_clip {
            sequence.video_tracks[index].name = "Webcam".into();
            sequence.video_tracks[index].items.push(clip);
        }
        if let Some(clip) = microphone_clip {
            if let Some(track) = sequence.audio_tracks.first_mut() {
                track.name = "Microphone".into();
                track.items.push(clip);
            }
        }
    }

    Ok(project)
}

fn media_info(
    name: &str,
    kind: MediaKind,
    duration: Tick,
    width: u32,
    height: u32,
    rate: FrameRate,
    codec: &str,
    container: &str,
) -> MediaInfo {
    MediaInfo {
        name: name.into(),
        kind,
        duration,
        video: Some(VideoStreamInfo {
            width,
            height,
            frame_rate: rate,
            par: (1, 1),
            codec: codec.into(),
            pixel_format: "RGB 8-bit".into(),
            color: ColorInfo::SRGB_FULL,
            has_alpha: false,
            bitrate: None,
            hdr: None,
            color_assumed: None,
        }),
        audio_streams: Vec::new(),
        container: container.into(),
        start_timecode: None,
        file_size: None,
    }
}

fn audio_media_info(capture: &MicrophoneCapture) -> MediaInfo {
    MediaInfo {
        name: "Microphone".into(),
        kind: MediaKind::AudioOnly,
        duration: ticks_from_ms(capture.duration_ms as i64),
        video: None,
        audio_streams: vec![AudioStreamInfo {
            sample_rate: capture.sample_rate,
            channels: capture.channels,
            codec: "PCM".into(),
            bits_per_sample: Some(16),
        }],
        container: "WAV".into(),
        start_timecode: None,
        file_size: None,
    }
}

/// Generate the still behind the inset screen picture. Blur mode uses the first visible frame;
/// the image lives beside the recording so the preview, the export and the `.fcproj` all match.
fn ensure_background_image(
    meta: &RecordingMeta,
    recording_dir: &Path,
    config: &BackgroundConfig,
) -> Result<PathBuf> {
    let path = recording_dir.join("background.jpg");
    let width = meta.width.max(1);
    let height = meta.height.max(1);
    let image = match config.mode {
        BackgroundMode::Color => image::RgbaImage::from_pixel(
            width,
            height,
            image::Rgba([config.color[0], config.color[1], config.color[2], 255]),
        ),
        BackgroundMode::Blur => {
            let (start, _) = meta.frame_range();
            let source = meta
                .frames
                .get(start)
                .and_then(|frame| {
                    image::open(curiorec_capture::frame_path(recording_dir, &frame.file)).ok()
                })
                .map(|image| image.to_rgba8());
            match source {
                Some(source) => {
                    let small = image::imageops::resize(
                        &source,
                        96,
                        54,
                        image::imageops::FilterType::Triangle,
                    );
                    let blurred = image::imageops::blur(&small, 6.0);
                    image::imageops::resize(
                        &blurred,
                        width,
                        height,
                        image::imageops::FilterType::Triangle,
                    )
                }
                None => image::RgbaImage::from_pixel(
                    width,
                    height,
                    image::Rgba([config.color[0], config.color[1], config.color[2], 255]),
                ),
            }
        }
    };
    image::DynamicImage::ImageRgba8(image)
        .to_rgb8()
        .save(&path)?;
    Ok(path)
}

/// Place the webcam on its own video track: constant Motion scale/position plus an Opacity mask
/// (circle or rounded rectangle). Mirroring uses FilmCraft's own Horizontal Flip effect.
fn apply_camera_overlay(
    clip: &mut TrackItem,
    capture: &CameraCapture,
    config: &CameraOverlayConfig,
    meta: &RecordingMeta,
) {
    let width = f64::from(meta.width.max(1));
    let height = f64::from(meta.height.max(1));
    let diameter = (config.size * width).max(8.0);
    let margin = config.margin * width;
    let center_x = match config.corner {
        CameraCorner::TopLeft | CameraCorner::BottomLeft => margin + diameter / 2.0,
        CameraCorner::TopRight | CameraCorner::BottomRight => {
            width - margin - diameter / 2.0
        }
    };
    let center_y = match config.corner {
        CameraCorner::TopLeft | CameraCorner::TopRight => margin + diameter / 2.0,
        CameraCorner::BottomLeft | CameraCorner::BottomRight => {
            height - margin - diameter / 2.0
        }
    };
    let scale = diameter / f64::from(capture.width.max(1)) * 100.0;

    if let Some(motion) = clip
        .effects
        .iter_mut()
        .find(|effect| effect.effect == "motion")
    {
        motion.enabled = true;
        if let Some(uniform) = motion.params.get_mut("uniform_scale") {
            uniform.value = ParamValue::Bool(true);
        }
        if let Some(value) = motion.params.get_mut("scale") {
            value.value = ParamValue::Float(scale);
            value.keyframes.clear();
        }
        if let Some(value) = motion.params.get_mut("position") {
            value.value = ParamValue::Vec2(Vec2::new(center_x, center_y));
            value.keyframes.clear();
        }
    }

    let clip_width = f64::from(capture.width.max(1));
    let clip_height = f64::from(capture.height.max(1));
    let path = match config.shape {
        CameraShape::Circle => MaskPath::ellipse(
            Vec2::new(clip_width / 2.0, clip_height / 2.0),
            Vec2::new(clip_width / 2.0, clip_height / 2.0),
        ),
        CameraShape::Rounded => MaskPath::rounded_rect(
            0.0,
            0.0,
            clip_width,
            clip_height,
            config.radius * clip_width.min(clip_height),
        ),
    };
    if let Some(opacity) = clip
        .effects
        .iter_mut()
        .find(|effect| effect.effect == "opacity")
    {
        let mut mask = Mask::new("Camera Shape", path);
        mask.mode = MaskMode::Add;
        mask.feather.value = ParamValue::Float(0.0);
        opacity.masks.push(mask);
    }

    if config.mirror {
        if let Some(def) = filmcraft_project::find_effect("horizontal_flip") {
            clip.effects.push(def.instance());
        }
    }
}

/// Build and write `<recording>.fcproj` beside the recording; returns the project path.
pub fn write_project(meta: &RecordingMeta, recording_dir: &Path) -> Result<PathBuf> {
    let project = build_project(meta, recording_dir)?;
    let bytes = filmcraft_format::encode(&project, true);
    let path = recording_dir.join(format!("CurioRec-{}.fcproj", meta.id));
    std::fs::write(&path, bytes)?;
    Ok(path)
}

/// Scale and centre a clip without keyframes (the inset screen sequence on the main timeline).
fn apply_motion_static(clip: &mut TrackItem, scale: f64, width: u32, height: u32) {
    let Some(motion) = clip
        .effects
        .iter_mut()
        .find(|effect| effect.effect == "motion")
    else {
        return;
    };
    motion.enabled = true;
    if let Some(uniform) = motion.params.get_mut("uniform_scale") {
        uniform.value = ParamValue::Bool(true);
    }
    if let Some(value) = motion.params.get_mut("scale") {
        value.value = ParamValue::Float(scale * 100.0);
        value.keyframes.clear();
    }
    if let Some(value) = motion.params.get_mut("position") {
        value.value = ParamValue::Vec2(Vec2::new(
            f64::from(width.max(1)) / 2.0,
            f64::from(height.max(1)) / 2.0,
        ));
        value.keyframes.clear();
    }
}

/// Convert zoom windows into Motion scale/position keyframes. Cursor following makes the camera
/// move inside a window, so the follow path is sampled (at ~8 Hz) rather than only four corners.
fn install_auto_zoom(
    clip: &mut TrackItem,
    segments: &[ZoomSegment],
    meta: &RecordingMeta,
    clip_duration: Tick,
    trim_start: u64,
    inset: f64,
) {
    let Some(motion) = clip
        .effects
        .iter_mut()
        .find(|effect| effect.effect == "motion")
    else {
        return;
    };
    motion.enabled = true;
    if let Some(uniform) = motion.params.get_mut("uniform_scale") {
        uniform.value = ParamValue::Bool(true);
    }

    let duration_ticks = clip.duration.0.max(clip_duration.0).max(1);
    let mut cursor: Vec<CursorSample> = meta.cursor.clone();
    for sample in &mut cursor {
        sample.t_ms = sample.t_ms.saturating_sub(trim_start);
    }

    let mut times: Vec<(Tick, f64, f64, f64)> = vec![(Tick::ZERO, 1.0, 0.5, 0.5)];
    let step = ticks_from_ms(120);
    for segment in segments {
        let start = ticks_from_ms(segment.start_ms as i64);
        let end = ticks_from_ms(segment.end_ms as i64);
        let ramp = meta.auto_zoom.ramp_ms.max(1);
        let from = ticks_from_ms(segment.start_ms.saturating_add(ramp) as i64);
        let to = ticks_from_ms(segment.end_ms.saturating_sub(ramp) as i64);
        times.push((start, 1.0, 0.5, 0.5));
        if from >= to {
            let middle = Tick((start.0 + end.0) / 2);
            let camera = camera_at_with_cursor(
                segments,
                &cursor,
                tick_ms(middle),
                &meta.auto_zoom,
            );
            times.push((middle, camera.zoom, camera.center_x, camera.center_y));
        } else {
            let mut time = from;
            loop {
                let camera =
                    camera_at_with_cursor(segments, &cursor, tick_ms(time), &meta.auto_zoom);
                times.push((time, camera.zoom, camera.center_x, camera.center_y));
                if time.0 >= to.0 {
                    break;
                }
                time = Tick((time.0 + step.0).min(to.0));
            }
        }
        times.push((end, 1.0, 0.5, 0.5));
    }
    let last_tick = Tick(duration_ticks.max(1));
    times.push((last_tick, 1.0, 0.5, 0.5));
    times.sort_by_key(|(time, _, _, _)| time.0);
    times.dedup_by_key(|(time, _, _, _)| time.0);

    if let Some(scale) = motion.params.get_mut("scale") {
        scale.keyframes.clear();
        scale.value = ParamValue::Float(inset * 100.0);
        for (time, zoom, _, _) in &times {
            if time.0 < 0 || time.0 > last_tick.0 {
                continue;
            }
            scale.put_keyframe(*time, ParamValue::Float(zoom * inset * 100.0));
        }
        for keyframe in &mut scale.keyframes {
            keyframe.interp = Interpolation::AutoBezier;
        }
    }
    if let Some(position) = motion.params.get_mut("position") {
        position.keyframes.clear();
        let center = Vec2::new(f64::from(meta.width) / 2.0, f64::from(meta.height) / 2.0);
        position.value = ParamValue::Vec2(center);
        for (time, zoom, cx, cy) in &times {
            if time.0 < 0 || time.0 > last_tick.0 {
                continue;
            }
            position.put_keyframe(
                *time,
                ParamValue::Vec2(focus_position(
                    *cx,
                    *cy,
                    *zoom * inset,
                    meta.width,
                    meta.height,
                )),
            );
        }
        for keyframe in &mut position.keyframes {
            keyframe.interp = Interpolation::AutoBezier;
        }
    }
}

fn tick_ms(tick: Tick) -> u64 {
    (tick.0.max(0) as f64 * 1000.0 / TICKS_PER_SECOND as f64).round() as u64
}

fn ticks_from_ms(ms: i64) -> Tick {
    Tick(ms.max(0) * TICKS_PER_SECOND / 1_000)
}

/// The Motion Position that puts the normalized focus point at the frame centre at `zoom`.
pub fn focus_position(cx: f64, cy: f64, zoom: f64, width: u32, height: u32) -> Vec2 {
    let w = f64::from(width.max(1));
    let h = f64::from(height.max(1));
    Vec2::new(w * (0.5 - zoom * (cx - 0.5)), h * (0.5 - zoom * (cy - 0.5)))
}

pub fn frame_rate(fps: u32) -> FrameRate {
    match fps {
        24 => FrameRate::FPS_24,
        25 => FrameRate::FPS_25,
        30 => FrameRate::FPS_30,
        50 => FrameRate::FPS_50,
        60 => FrameRate::FPS_60,
        other => FrameRate::new(i64::from(other.max(1)), 1),
    }
}

/// A copy of a recording's effect settings (the inspector edits these).
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectSettings {
    pub auto_zoom: AutoZoomConfig,
    pub cursor_overlay: CursorOverlayConfig,
}

/// The zoom windows for a recording, for the timeline overlay in the editor.
pub fn zoom_segments(meta: &RecordingMeta) -> Vec<ZoomSegment> {
    let duration = meta.full_duration_ms();
    let mut segments = match &meta.zoom_segments {
        Some(manual) => manual.clone(),
        None => plan_zoom_segments_with_duration(
            &meta.cursor,
            &meta.auto_zoom,
            meta.full_duration_ms(),
        ),
    };
    for segment in &mut segments {
        segment.start_ms = segment.start_ms.min(duration);
        segment.end_ms = segment.end_ms.min(duration);
        segment.zoom = segment.zoom.clamp(1.0, 4.0);
        segment.center_x = segment.center_x.clamp(0.0, 1.0);
        segment.center_y = segment.center_y.clamp(0.0, 1.0);
    }
    segments.retain(|segment| segment.end_ms > segment.start_ms);
    segments.sort_by_key(|segment| segment.start_ms);
    segments
}

/// Camera state at a time, for the live preview canvas.
pub fn camera_at_time(meta: &RecordingMeta, t_ms: u64) -> curiorec_effects::CameraState {
    let segments = zoom_segments(meta);
    camera_at_with_cursor(&segments, &meta.cursor, t_ms, &meta.auto_zoom)
}

/// A compact JSON document beside the project, for tools that only read sidecars.
pub fn sidecar_json(meta: &RecordingMeta, dir: &Path) -> Result<PathBuf> {
    let path = dir.join("curiorec.json");
    let body = json!({
        "schema": "curiorec.recording/1",
        "recording": meta.id,
        "frameRate": meta.fps,
        "durationMs": meta.duration_ms,
        "autoZoom": meta.auto_zoom,
        "cursorOverlay": meta.cursor_overlay,
        "trim": meta.trim,
        "zoomSegments": zoom_segments(meta),
        "subtitles": meta.subtitles,
        "camera": meta.camera,
        "microphone": meta.microphone,
        "cameraOverlay": meta.camera_overlay,
        "background": meta.background,
    });
    std::fs::write(&path, serde_json::to_vec_pretty(&body).unwrap_or_default())?;
    Ok(path)
}

/// A recording row for the library, plus the paths the Tauri layer needs.
pub fn summary(meta: &RecordingMeta, dir: &Path) -> RecordingSummary {
    RecordingSummary {
        id: meta.id.clone(),
        title: meta.title.clone(),
        width: meta.width,
        height: meta.height,
        fps: meta.fps,
        duration_ms: meta
            .trim
            .map(|trim| trim.end_ms.saturating_sub(trim.start_ms))
            .unwrap_or(meta.duration_ms),
        frame_count: {
            let (start, end) = meta.frame_range();
            end.saturating_sub(start)
        },
        started_at: meta.started_at.clone(),
        project_path: meta.project_path.clone().or_else(|| {
            Some(path_string(
                &dir.join(format!("CurioRec-{}.fcproj", meta.id)),
            ))
        }),
        preview_file: meta.preview_file().map(str::to_string),
        preview_path: meta
            .preview_file()
            .map(|file| path_string(&dir.join("frames").join(file))),
    }
}

fn path_string(path: &Path) -> String {
    path.to_string_lossy().to_string()
}

/// Ticks per second, re-exported for the UI's ruler.
pub const TICKS_PER_SEC: i64 = TICKS_PER_SECOND;

#[cfg(test)]
mod tests {
    use super::*;
    use curiorec_capture::{CaptureSource, CapturedFrame, SourceKind};
    use curiorec_effects::CursorSample;

    fn sample(t: u64, x: f64, y: f64, buttons: u8) -> CursorSample {
        CursorSample::new(t, x, y).with_buttons(buttons)
    }

    fn meta() -> RecordingMeta {
        RecordingMeta {
            id: "test".into(),
            title: "Test recording".into(),
            source: CaptureSource {
                id: "monitor:1".into(),
                kind: SourceKind::Monitor,
                title: "Display 1".into(),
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
            video: None,
            frames: (0..120)
                .map(|i| CapturedFrame {
                    index: i,
                    t_ms: u64::from(i) * 33,
                    file: format!("frame_{i:06}.jpg"),
                })
                .collect(),
            cursor: vec![
                sample(0, 0.2, 0.2, 0),
                sample(400, 0.2, 0.2, 1),
                sample(800, 0.22, 0.2, 0),
                sample(1_200, 0.2, 0.2, 0),
            ],
            auto_zoom: AutoZoomConfig::default(),
            cursor_overlay: CursorOverlayConfig::default(),
            camera: None,
            microphone: None,
            camera_overlay: CameraOverlayConfig::default(),
            background: BackgroundConfig::default(),
            subtitles: Vec::new(),
            trim: None,
            zoom_segments: None,
            project_path: None,
        }
    }

    #[test]
    fn build_project_round_trips_through_the_upstream_format() {
        let meta = meta();
        let dir = std::env::temp_dir().join("curiorec-adapter-test");
        let project = build_project(&meta, &dir).unwrap();
        let bytes = filmcraft_format::encode(&project, false);
        let loaded = filmcraft_format::decode(&bytes).unwrap();
        let sequences: Vec<_> = loaded.project.sequences().collect();
        assert_eq!(sequences.len(), 1);
        let sequence = sequences[0].as_sequence().unwrap();
        assert_eq!(sequence.video_tracks.len(), 1);
        assert_eq!(sequence.video_tracks[0].items.len(), 1);
        let clip = &sequence.video_tracks[0].items[0];
        assert_eq!(clip.duration, frame_rate(30).tick_of(120));
        let motion = clip.effects.iter().find(|e| e.effect == "motion").unwrap();
        assert!(motion.params.get("scale").is_some_and(|p| p.is_animated()));
    }

    #[test]
    fn trim_limits_the_project_and_manual_zoom_is_used() {
        let mut meta = meta();
        meta.trim = Some(curiorec_capture::ClipTrim {
            start_ms: 1_000,
            end_ms: 3_000,
        });
        meta.zoom_segments = Some(vec![ZoomSegment {
            start_ms: 1_500,
            end_ms: 2_500,
            center_x: 0.6,
            center_y: 0.4,
            zoom: 2.0,
        }]);
        let project = build_project(&meta, std::env::temp_dir().as_path()).unwrap();
        let sequence = project.sequences().next().unwrap().as_sequence().unwrap();
        let clip = &sequence.video_tracks[0].items[0];
        assert_eq!(clip.duration, frame_rate(30).tick_of(60));
        assert_eq!(clip.source_in, Tick::ZERO);
        let motion = clip.effects.iter().find(|e| e.effect == "motion").unwrap();
        let scale = motion.params.get("scale").unwrap();
        assert!(
            scale
                .keyframes
                .iter()
                .any(|key| (key.value.as_f64().unwrap_or(0.0) - 200.0).abs() < 0.01)
        );
    }

    #[test]
    fn background_and_webcam_become_extra_video_tracks() {
        let mut meta = meta();
        meta.background = BackgroundConfig {
            enabled: true,
            inset: 0.9,
            mode: BackgroundMode::Color,
            color: [12, 12, 12],
            radius: 0.01,
        };
        meta.camera = Some(CameraCapture {
            device: "Test camera".into(),
            width: 360,
            height: 360,
            fps: 15,
            frame_count: 2,
            offset_ms: 0,
        });
        meta.camera_overlay = CameraOverlayConfig {
            shape: CameraShape::Rounded,
            corner: CameraCorner::TopRight,
            ..Default::default()
        };
        meta.microphone = Some(MicrophoneCapture {
            device: "Test mic".into(),
            file: "microphone.wav".into(),
            sample_rate: 48_000,
            channels: 1,
            offset_ms: 0,
            duration_ms: 4_000,
        });
        let dir = std::env::temp_dir().join("curiorec-adapter-camera-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("camera")).unwrap();
        image::RgbImage::new(360, 360)
            .save(dir.join("camera").join("frame_000001.jpg"))
            .unwrap();
        std::fs::write(dir.join("microphone.wav"), vec![0u8; 44 + 1_920]).unwrap();

        let project = build_project(&meta, &dir).unwrap();
        let sequence = project.sequences().next().unwrap().as_sequence().unwrap();
        assert_eq!(sequence.video_tracks.len(), 3);
        assert_eq!(sequence.audio_tracks.len(), 1);
        assert_eq!(sequence.audio_tracks[0].name, "Microphone");
        assert_eq!(sequence.video_tracks[0].name, "Background");
        assert_eq!(sequence.video_tracks[1].name, "Screen");
        assert_eq!(sequence.video_tracks[2].name, "Webcam");

        let screen = &sequence.video_tracks[1].items[0];
        let motion = screen.effects.iter().find(|e| e.effect == "motion").unwrap();
        let scale = motion.params.get("scale").unwrap();
        assert!((scale.value.as_f64().unwrap_or(0.0) - 90.0).abs() < 0.01);
        let nested = project.sequence(screen.item).unwrap();
        assert_eq!(nested.video_tracks.len(), 1);
        let nested_motion = nested.video_tracks[0].items[0]
            .effects
            .iter()
            .find(|e| e.effect == "motion")
            .unwrap();
        assert!(nested_motion
            .params
            .get("scale")
            .is_some_and(|param| param.is_animated()));

        let camera = &sequence.video_tracks[2].items[0];
        assert!(camera.effects.iter().any(|e| e.effect == "horizontal_flip"));
        let opacity = camera.effects.iter().find(|e| e.effect == "opacity").unwrap();
        assert_eq!(opacity.masks.len(), 1);

        let bytes = filmcraft_format::encode(&project, false);
        let loaded = filmcraft_format::decode(&bytes).unwrap();
        let sequence = loaded
            .project
            .sequences()
            .next()
            .unwrap()
            .as_sequence()
            .unwrap();
        assert_eq!(sequence.video_tracks.len(), 3);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn focus_position_moves_the_picture_the_other_way() {
        let p = focus_position(0.75, 0.5, 2.0, 1920, 1080);
        assert!(p.x < 960.0);
        assert!((p.y - 540.0).abs() < 1e-6);
    }

    #[test]
    fn frame_rate_matches_common_values() {
        assert_eq!(frame_rate(30), FrameRate::FPS_30);
        assert_eq!(frame_rate(13), FrameRate::new(13, 1));
    }
}
