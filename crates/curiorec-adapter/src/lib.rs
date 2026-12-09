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
    Interpolation, ItemId, ItemKind, Label, Mask, MaskMode, MaskPath, MediaClip, MediaRef,
    ParamValue, Project, SequenceSettings, TrackItem, TrackKind,
};
use filmcraft_time::{FrameRate, TICKS_PER_SECOND, Tick, TimeRange};
use serde_json::json;
use thiserror::Error;

use curiorec_capture::{
    CameraCapture, MicrophoneCapture, RecordingMeta, RecordingSummary, SystemAudioCapture,
};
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
    #[error("{0}")]
    Unsupported(String),
}

pub type Result<T> = std::result::Result<T, AdapterError>;

/// Build the in-memory FilmCraft project for a recording.
///
/// The screen is one clip: an image sequence for legacy frame recordings, or the screen movie for
/// native recordings. Optional background and webcam clips become real video tracks
/// (bottom → top: background, screen, webcam). Cursor following is baked into dense Motion
/// position/scale keyframes; the cursor track and CurioRec-only settings are attached as media item
/// metadata and stay in `meta.json` beside the project.
pub fn build_project(meta: &RecordingMeta, recording_dir: &Path) -> Result<Project> {
    Ok(build_project_with_sequence(meta, recording_dir)?.0)
}

/// [`build_project`] plus the id of the timeline sequence, which interchange exporters need.
pub fn build_project_with_sequence(
    meta: &RecordingMeta,
    recording_dir: &Path,
) -> Result<(Project, ItemId)> {
    let rate = frame_rate(meta.fps);
    let (trim_start, trim_end) = meta.trim_bounds();
    let duration = ticks_from_ms(trim_end.saturating_sub(trim_start) as i64);
    let video = meta
        .video
        .as_deref()
        .filter(|file| !file.trim().is_empty())
        .filter(|_| meta.frames.is_empty());
    let first = if video.is_some() {
        None
    } else {
        let (start_frame, _) = meta.frame_range();
        Some(
            meta.frames
                .get(start_frame)
                .ok_or(AdapterError::EmptyRecording)?,
        )
    };
    let screen_path = match (video, first) {
        (Some(file), _) => recording_dir.join(file),
        (None, Some(frame)) => recording_dir.join("frames").join(&frame.file),
        (None, None) => return Err(AdapterError::EmptyRecording),
    };

    let background = meta.background.sane();
    let camera_overlay = meta.camera_overlay.sane();
    let camera = meta
        .camera
        .as_ref()
        .filter(|capture| capture.frame_count > 0);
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
                path: path_string(&screen_path),
            },
            info: {
                let (kind, codec, container, length) = match video {
                    Some(_) => (
                        MediaKind::Movie,
                        "H.264",
                        "MP4",
                        ticks_from_ms(meta.duration_ms.max(1) as i64),
                    ),
                    None => (
                        MediaKind::ImageSequence,
                        "JPEG sequence",
                        "Image Sequence",
                        duration,
                    ),
                };
                media_info(
                    &meta.title,
                    kind,
                    length,
                    meta.width,
                    meta.height,
                    rate,
                    codec,
                    container,
                )
            },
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
        item.metadata
            .insert("CurioRec Recording".into(), meta.id.clone());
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
        item.metadata
            .insert("CurioRec Cursor Track".into(), "meta.json".into());
        item.metadata
            .insert("CurioRec Effects".into(), "curiorec.json".into());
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
        let first_camera = recording_dir.join("camera").join("frame_000001.jpg");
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

    let system_audio_item = meta.system_audio.as_ref().and_then(|capture| {
        let path = recording_dir.join(&capture.file);
        if !path.exists() {
            return None;
        }
        let item = project.add_item(
            "System Audio",
            Label::Teal,
            ItemKind::Media(Box::new(MediaClip {
                media: MediaRef::File {
                    path: path_string(&path),
                },
                info: system_audio_media_info(capture),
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
                "CurioRec System Audio".into(),
                serde_json::to_string(capture).unwrap_or_default(),
            );
        }
        Some((item, capture))
    });

    let video_tracks = 1 + usize::from(background_on) + usize::from(camera_item.is_some());
    let audio_tracks =
        usize::from(microphone_item.is_some()) + usize::from(system_audio_item.is_some());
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
    let screen_source_in = if video.is_some() {
        // The movie starts at the recording's start; the trim is an in-point into it.
        ticks_from_ms(trim_start as i64)
    } else {
        Tick::ZERO
    };
    let screen_clip = if background_on {
        let nested_item =
            project.new_sequence(&format!("{} - Screen", meta.title), settings, 1, 0, None);
        let mut clip = project
            .make_track_item(
                screen_item,
                TrackKind::Video,
                Tick::ZERO,
                TimeRange::new(Tick::ZERO, duration),
                rate,
            )
            .ok_or_else(|| AdapterError::Format("cannot create the screen clip".into()))?;
        clip.source_in = screen_source_in;
        clip.duration = duration;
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
        clip.source_in = screen_source_in;
        clip.duration = duration;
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
        clip.frame_hold =
            Some(camera_rate.tick_of(i64::from(capture.frame_count.saturating_sub(1))));
        apply_camera_overlay(&mut clip, capture, &camera_overlay, meta);
        Some(clip)
    });

    let microphone_clip = microphone_item.and_then(|(item, capture)| {
        place_audio_clip(
            &mut project,
            item,
            capture.duration_ms,
            meta.video_offset_ms,
            capture.offset_ms,
            trim_start,
            duration,
            rate,
        )
    });

    let system_audio_clip = system_audio_item.and_then(|(item, capture)| {
        place_audio_clip(
            &mut project,
            item,
            capture.duration_ms,
            meta.video_offset_ms,
            capture.offset_ms,
            trim_start,
            duration,
            rate,
        )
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
        let mut audio_index = 0;
        if let Some(clip) = microphone_clip
            && let Some(track) = sequence.audio_tracks.get_mut(audio_index)
        {
            track.name = "Microphone".into();
            track.items.push(clip);
            audio_index += 1;
        }
        if let Some(clip) = system_audio_clip
            && let Some(track) = sequence.audio_tracks.get_mut(audio_index)
        {
            track.name = "System Audio".into();
            track.items.push(clip);
        }
    }

    Ok((project, sequence_item))
}

/// Place an audio recording on the timeline, honouring the trim and the track's own start offset.
///
/// `capture_offset_ms` and `video_offset_ms` are both measured from the session start (side tracks
/// are opened before the screen because devices start slowly). Adding the trim to the video offset
/// gives the session time the export starts at; anything the audio recorded before that is skipped.
#[allow(
    clippy::too_many_arguments,
    reason = "the audio placement inputs are independent timings; a struct would not read better"
)]
fn place_audio_clip(
    project: &mut Project,
    item: ItemId,
    capture_duration_ms: u64,
    video_offset_ms: u64,
    capture_offset_ms: u64,
    trim_start_ms: u64,
    sequence_duration: Tick,
    rate: FrameRate,
) -> Option<TrackItem> {
    let target_ms = video_offset_ms.saturating_add(trim_start_ms);
    let (timeline_start_ms, source_in_ms) = if target_ms >= capture_offset_ms {
        (0, target_ms - capture_offset_ms)
    } else {
        (capture_offset_ms - target_ms, 0)
    };
    if capture_duration_ms <= source_in_ms {
        return None;
    }
    let start = ticks_from_ms(timeline_start_ms as i64);
    let source_in = ticks_from_ms(source_in_ms as i64);
    let available = ticks_from_ms((capture_duration_ms - source_in_ms) as i64);
    let remaining = sequence_duration.0.saturating_sub(start.0);
    let length = available.0.min(remaining);
    if length <= 0 {
        return None;
    }
    project.make_track_item(
        item,
        TrackKind::Audio,
        start,
        TimeRange::new(source_in, Tick(length)),
        rate,
    )
}

#[allow(
    clippy::too_many_arguments,
    reason = "media metadata mirrors the media item fields; a builder would only move the arguments"
)]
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

fn system_audio_media_info(capture: &SystemAudioCapture) -> MediaInfo {
    MediaInfo {
        name: "System Audio".into(),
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
                .or_else(|| {
                    // Native recordings have a poster frame instead of a frame sequence.
                    let poster = recording_dir.join("preview.jpg");
                    poster.exists().then(|| image::open(poster).ok()).flatten()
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
        CameraCorner::TopRight | CameraCorner::BottomRight => width - margin - diameter / 2.0,
    };
    let center_y = match config.corner {
        CameraCorner::TopLeft | CameraCorner::TopRight => margin + diameter / 2.0,
        CameraCorner::BottomLeft | CameraCorner::BottomRight => height - margin - diameter / 2.0,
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

    if config.mirror
        && let Some(def) = filmcraft_project::find_effect("horizontal_flip")
    {
        clip.effects.push(def.instance());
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

/// A Final Cut Pro 7 XML document plus the notes the engine's writer could not represent.
pub struct XmlExport {
    pub bytes: Vec<u8>,
    pub warnings: Vec<String>,
}

/// Export the timeline as Final Cut Pro 7 XML (`xmeml`), the dialect Premiere Pro imports natively.
///
/// The document is written by the upstream `filmcraft-interchange` crate from the project built
/// here: CurioRec only calls the engine, and never modifies it. Native MP4 recordings are exported
/// as a movie clip so the zoom/pan Motion keyframes become Premiere's Motion effect keyframes.
pub fn export_fcp7(meta: &RecordingMeta, recording_dir: &Path) -> Result<XmlExport> {
    if meta.video.is_none() {
        return Err(AdapterError::Unsupported(
            "Final Cut Pro 7 XML needs a movie recording; export the JPEG-frame recording as MP4 first"
                .into(),
        ));
    }
    let (project, sequence) = build_project_with_sequence(meta, recording_dir)?;
    let options = filmcraft_interchange::ExportOptions {
        name: Some(meta.title.clone()),
        xmeml_version: 5,
        ..Default::default()
    };
    let (bytes, report) = filmcraft_interchange::export(
        &project,
        sequence,
        filmcraft_interchange::Format::Fcp7Xml,
        &options,
    )
    .map_err(|error| AdapterError::Format(error.to_string()))?;
    let warnings = report
        .entries
        .into_iter()
        .map(|entry| entry.message)
        .collect();
    Ok(XmlExport { bytes, warnings })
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

/// Convert zoom windows into Motion scale/position keyframes. The camera is sampled densely through
/// the ease-in/out ramps (16 ms) and more coarsely while it holds (100 ms), so the engine reproduces
/// CurioRec's cosine ease with plain Linear keyframes instead of Bezier handles.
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

    // The camera curve is a cosine ease in and out, so the ramp must be sampled densely: a linear
    // keyframe pair across the ramp would draw a straight line, not the ease. Keyframes are Linear
    // (no Bezier handles) and the curve lives in the sampled values.
    let ramp_ticks = ticks_from_ms(meta.auto_zoom.ramp_ms.max(1) as i64).0.max(1);
    let fast_step = ticks_from_ms(16).0.max(1);
    let slow_step = ticks_from_ms(100).0.max(1);
    let last_tick = Tick(duration_ticks.max(1));
    let mut times: Vec<(Tick, f64, f64, f64)> = vec![(Tick::ZERO, 1.0, 0.5, 0.5)];
    for segment in segments {
        let start = ticks_from_ms(segment.start_ms as i64);
        let end = ticks_from_ms(segment.end_ms as i64);
        if end.0 <= start.0 {
            continue;
        }
        let mut time = start.0;
        while time <= end.0 {
            let camera =
                camera_at_with_cursor(segments, &cursor, tick_ms(Tick(time)), &meta.auto_zoom);
            times.push((Tick(time), camera.zoom, camera.center_x, camera.center_y));
            let near_edge = time - start.0 <= ramp_ticks || end.0 - time <= ramp_ticks;
            time += if near_edge { fast_step } else { slow_step };
        }
        let camera = camera_at_with_cursor(segments, &cursor, tick_ms(end), &meta.auto_zoom);
        times.push((end, camera.zoom, camera.center_x, camera.center_y));
    }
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
            keyframe.interp = Interpolation::Linear;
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
            keyframe.interp = Interpolation::Linear;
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
        None => {
            plan_zoom_segments_with_duration(&meta.cursor, &meta.auto_zoom, meta.full_duration_ms())
        }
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
        "systemAudio": meta.system_audio,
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
    // Interchange documents store absolute paths; a relative path would resolve against the XML
    // file's folder and break on import in another application.
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    absolute.to_string_lossy().to_string()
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

    /// A clean fixture directory under the workspace `target/`, which is always writable.
    fn test_dir(name: &str) -> std::path::PathBuf {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/test-tmp")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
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
            video_offset_ms: 0,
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
            system_audio: None,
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
        let dir = test_dir("curiorec-adapter-camera-test");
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
        let motion = screen
            .effects
            .iter()
            .find(|e| e.effect == "motion")
            .unwrap();
        let scale = motion.params.get("scale").unwrap();
        assert!((scale.value.as_f64().unwrap_or(0.0) - 90.0).abs() < 0.01);
        let nested = project.sequence(screen.item).unwrap();
        assert_eq!(nested.video_tracks.len(), 1);
        let nested_motion = nested.video_tracks[0].items[0]
            .effects
            .iter()
            .find(|e| e.effect == "motion")
            .unwrap();
        assert!(
            nested_motion
                .params
                .get("scale")
                .is_some_and(|param| param.is_animated())
        );

        let camera = &sequence.video_tracks[2].items[0];
        assert!(camera.effects.iter().any(|e| e.effect == "horizontal_flip"));
        let opacity = camera
            .effects
            .iter()
            .find(|e| e.effect == "opacity")
            .unwrap();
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

    #[test]
    fn zoom_keyframes_are_linear_samples_of_the_cosine_ease() {
        let mut meta = meta();
        meta.auto_zoom.ramp_ms = 400;
        meta.zoom_segments = Some(vec![ZoomSegment {
            start_ms: 1_000,
            end_ms: 3_000,
            center_x: 0.75,
            center_y: 0.5,
            zoom: 2.0,
        }]);
        let project = build_project(&meta, std::env::temp_dir().as_path()).unwrap();
        let sequence = project.sequences().next().unwrap().as_sequence().unwrap();
        let clip = &sequence.video_tracks[0].items[0];
        let scale = clip
            .effect("motion")
            .unwrap()
            .param("scale")
            .unwrap()
            .clone();
        assert!(
            scale
                .keyframes
                .iter()
                .all(|key| key.interp == Interpolation::Linear),
            "the ease must be baked into Linear keyframes, not Bezier handles"
        );
        let at = |ms: u64| {
            scale
                .value_at(Tick(ms as i64 * TICKS_PER_SECOND / 1_000))
                .as_f64()
                .unwrap_or(0.0)
        };
        // 100 % outside, 200 % during the hold; the ramp midpoint is about 150 % because the cosine
        // ease is symmetric, and the very start is still close to neutral.
        assert!((at(500) - 100.0).abs() < 1.0);
        assert!((at(1_000) - 100.0).abs() < 1.0);
        assert!(
            (at(1_200) - 150.0).abs() < 8.0,
            "ramp midpoint: {}",
            at(1_200)
        );
        assert!((at(1_400) - 200.0).abs() < 1.0);
        assert!((at(2_000) - 200.0).abs() < 1.0);
        assert!((at(3_000) - 100.0).abs() < 1.0);
    }

    #[test]
    fn fcp7_xml_carries_zoom_scale_and_center_keyframes() {
        let mut meta = meta();
        meta.video = Some("screen.mp4".into());
        meta.frames.clear();
        meta.auto_zoom.ramp_ms = 400;
        meta.zoom_segments = Some(vec![ZoomSegment {
            start_ms: 1_000,
            end_ms: 3_000,
            center_x: 0.75,
            center_y: 0.5,
            zoom: 2.0,
        }]);
        let dir = test_dir("curiorec-adapter-xml-zoom");
        std::fs::write(dir.join("screen.mp4"), b"not a real movie").unwrap();

        let exported = export_fcp7(&meta, &dir).unwrap();
        let text = String::from_utf8_lossy(&exported.bytes);
        let scale = text
            .split("<parameterid>scale</parameterid>")
            .nth(1)
            .expect("the Motion scale parameter");
        assert!(
            scale.contains("<value>200</value>"),
            "the zoom does not reach 200 %: {scale}"
        );
        assert!(
            scale.matches("<keyframe>").count() > 3,
            "the scale has only the neutral keyframes: {scale}"
        );
        let center = text
            .split("<parameterid>center</parameterid>")
            .nth(1)
            .expect("the Motion center parameter");
        assert!(
            center.matches("<keyframe>").count() > 3,
            "the camera centre is not animated: {center}"
        );
    }

    #[test]
    fn audio_tracks_start_at_their_recorded_offset() {
        let dir = test_dir("curiorec-adapter-audio-offset");
        std::fs::write(dir.join("microphone.wav"), vec![0u8; 44]).unwrap();
        let mut meta = meta();
        meta.microphone = Some(MicrophoneCapture {
            device: "Test mic".into(),
            file: "microphone.wav".into(),
            sample_rate: 48_000,
            channels: 1,
            offset_ms: 500,
            duration_ms: 4_000,
        });
        let project = build_project(&meta, &dir).unwrap();
        let sequence = project.sequences().next().unwrap().as_sequence().unwrap();
        let clip = &sequence.audio_tracks[0].items[0];
        assert_eq!(clip.start, ticks_from_ms(500));
        assert_eq!(clip.source_in, Tick::ZERO);
        assert_eq!(clip.duration, frame_rate(30).tick_of(105));

        // Trimming past the track's start turns the difference into an in-point instead of a delay.
        meta.trim = Some(curiorec_capture::ClipTrim {
            start_ms: 1_000,
            end_ms: 4_000,
        });
        let project = build_project(&meta, &dir).unwrap();
        let sequence = project.sequences().next().unwrap().as_sequence().unwrap();
        let clip = &sequence.audio_tracks[0].items[0];
        assert_eq!(clip.start, Tick::ZERO);
        assert_eq!(clip.source_in, ticks_from_ms(500));
        assert_eq!(clip.duration, frame_rate(30).tick_of(90));

        // The side track opened before the screen did: its pre-roll is skipped instead of playing
        // early, and the clip still starts at the timeline's zero.
        meta.trim = None;
        meta.video_offset_ms = 500;
        meta.microphone = Some(MicrophoneCapture {
            offset_ms: 0,
            ..meta.microphone.unwrap()
        });
        let project = build_project(&meta, &dir).unwrap();
        let sequence = project.sequences().next().unwrap().as_sequence().unwrap();
        let clip = &sequence.audio_tracks[0].items[0];
        assert_eq!(clip.start, Tick::ZERO);
        assert_eq!(clip.source_in, ticks_from_ms(500));
        assert_eq!(clip.duration, frame_rate(30).tick_of(105));
    }

    #[test]
    fn native_movie_becomes_a_movie_project_with_both_audio_tracks() {
        let mut meta = meta();
        meta.video = Some("screen.mp4".into());
        meta.frames.clear();
        meta.microphone = Some(MicrophoneCapture {
            device: "Test mic".into(),
            file: "microphone.wav".into(),
            sample_rate: 48_000,
            channels: 1,
            offset_ms: 0,
            duration_ms: 4_000,
        });
        meta.system_audio = Some(curiorec_capture::SystemAudioCapture {
            device: "System Audio".into(),
            file: "system_audio.wav".into(),
            sample_rate: 48_000,
            channels: 2,
            offset_ms: 0,
            duration_ms: 4_000,
        });
        let dir = test_dir("curiorec-adapter-movie-test");
        std::fs::write(dir.join("screen.mp4"), b"not a real movie").unwrap();
        std::fs::write(dir.join("microphone.wav"), vec![0u8; 44]).unwrap();
        std::fs::write(dir.join("system_audio.wav"), vec![0u8; 44]).unwrap();

        let project = build_project(&meta, &dir).unwrap();
        let sequence = project.sequences().next().unwrap().as_sequence().unwrap();
        assert_eq!(sequence.audio_tracks.len(), 2);
        assert_eq!(sequence.audio_tracks[0].name, "Microphone");
        assert_eq!(sequence.audio_tracks[1].name, "System Audio");
        let screen = &sequence.video_tracks[0].items[0];
        let media = match &project.item(screen.item).unwrap().kind {
            ItemKind::Media(media) => media,
            _ => panic!("the screen clip should reference media"),
        };
        assert_eq!(media.info.kind, MediaKind::Movie);
        assert!(matches!(&media.media, MediaRef::File { path } if path.ends_with("screen.mp4")));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn exports_fcp7_xml_through_the_upstream_interchange_writer() {
        let mut meta = meta();
        meta.video = Some("screen.mp4".into());
        meta.frames.clear();
        meta.microphone = Some(MicrophoneCapture {
            device: "Test mic".into(),
            file: "microphone.wav".into(),
            sample_rate: 48_000,
            channels: 1,
            offset_ms: 0,
            duration_ms: 4_000,
        });
        meta.system_audio = Some(curiorec_capture::SystemAudioCapture {
            device: "System Audio".into(),
            file: "system_audio.wav".into(),
            sample_rate: 48_000,
            channels: 2,
            offset_ms: 0,
            duration_ms: 4_000,
        });
        let dir = test_dir("curiorec-adapter-xml-test");
        std::fs::write(dir.join("screen.mp4"), b"not a real movie").unwrap();
        std::fs::write(dir.join("microphone.wav"), vec![0u8; 44]).unwrap();
        std::fs::write(dir.join("system_audio.wav"), vec![0u8; 44]).unwrap();

        let exported = export_fcp7(&meta, &dir).unwrap();
        let text = String::from_utf8_lossy(&exported.bytes);
        assert!(text.contains("<xmeml"), "not an xmeml document");
        assert!(text.contains("screen.mp4"), "the movie is not linked");
        assert!(
            text.contains("Basic Motion"),
            "the zoom is not a Motion filter"
        );
        assert!(
            text.contains("System Audio"),
            "the loopback track is missing"
        );
        assert!(text.contains("<keyframe>"), "the zoom has no keyframes");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
