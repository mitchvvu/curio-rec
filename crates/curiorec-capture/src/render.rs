//! Renders a recording's trimmed frames with the CurioRec effects baked in, for video export.
//!
//! The editor preview applies zoom and the cursor in the webview; an exported MP4/GIF cannot use
//! that path, so this module produces a temporary JPEG sequence with the same framing.

use std::path::Path;

use image::{Rgba, RgbaImage};

use curiorec_effects::{
    BackgroundConfig, CameraCorner, CameraOverlayConfig, CameraShape, CursorClickEffect,
    CursorOverlayConfig, CursorState, CursorStyle, camera_at_with_cursor, cursor_at,
    plan_zoom_segments_with_duration,
};

use crate::{CaptureError, RecordingMeta, Result};

/// Render the trimmed frames into `out_dir` as `frame_000000.jpg`; returns the frame count.
pub fn render_export_frames(
    meta: &RecordingMeta,
    recording_dir: &Path,
    out_dir: &Path,
    include_effects: bool,
    mut on_progress: impl FnMut(usize, usize),
) -> Result<usize> {
    let (start, end) = meta.frame_range();
    let frames = meta.frames.get(start..end).unwrap_or(&[]);
    if frames.is_empty() {
        return Err(CaptureError::Backend(
            "the trimmed range has no frames".into(),
        ));
    }
    std::fs::create_dir_all(out_dir)?;

    let segments = match &meta.zoom_segments {
        Some(manual) => manual.clone(),
        None => {
            plan_zoom_segments_with_duration(&meta.cursor, &meta.auto_zoom, meta.full_duration_ms())
        }
    };
    let overlay = CursorOverlayConfig {
        enabled: include_effects && meta.cursor_overlay.enabled,
        ..meta.cursor_overlay
    };
    let background = meta.background.sane();
    let background_on = include_effects && background.enabled;
    let inset = if background_on { background.inset } else { 1.0 };
    let background_image = if background_on {
        Some(load_background(meta, recording_dir, &background))
    } else {
        None
    };

    for (index, frame) in frames.iter().enumerate() {
        let source = image::open(crate::frame_path(recording_dir, &frame.file))?.to_rgba8();
        let camera = if include_effects {
            camera_at_with_cursor(&segments, &meta.cursor, frame.t_ms, &meta.auto_zoom)
        } else {
            curiorec_effects::CameraState::NEUTRAL
        };
        let (width, height) = (source.width(), source.height());
        let (content_w, content_h) = if inset < 0.999 {
            (
                (f64::from(width) * inset).round().max(8.0) as u32,
                (f64::from(height) * inset).round().max(8.0) as u32,
            )
        } else {
            (width, height)
        };
        let mut content = render_camera(
            &source,
            camera.zoom,
            camera.center_x,
            camera.center_y,
            content_w,
            content_h,
        )?;

        let mut rendered = if let Some(background_image) = &background_image {
            let mut canvas = RgbaImage::new(width, height);
            if background_image.width() == width && background_image.height() == height {
                image::imageops::replace(&mut canvas, background_image, 0, 0);
            } else {
                let backdrop = image::imageops::resize(
                    background_image,
                    width,
                    height,
                    image::imageops::FilterType::Triangle,
                );
                image::imageops::replace(&mut canvas, &backdrop, 0, 0);
            }
            let radius = background.radius * f64::from(content_w);
            apply_rounded_alpha(&mut content, radius);
            let offset_x = (width.saturating_sub(content_w)) / 2;
            let offset_y = (height.saturating_sub(content_h)) / 2;
            image::imageops::overlay(
                &mut canvas,
                &content,
                i64::from(offset_x),
                i64::from(offset_y),
            );
            canvas
        } else {
            content
        };
        let (offset_x, offset_y) = if inset < 0.999 {
            (
                f64::from(width.saturating_sub(content_w)) / 2.0,
                f64::from(height.saturating_sub(content_h)) / 2.0,
            )
        } else {
            (0.0, 0.0)
        };

        if include_effects {
            if let Some(cursor) =
                cursor_at(&meta.cursor, frame.t_ms, &overlay).filter(|cursor| cursor.visible)
            {
                let view = crop_rect(width, height, camera.zoom, camera.center_x, camera.center_y);
                let scale_x = f64::from(content_w) / f64::from(view.2.max(1));
                let scale_y = f64::from(content_h) / f64::from(view.3.max(1));
                let x = (cursor.x * f64::from(width) - f64::from(view.0)) * scale_x + offset_x;
                let y = (cursor.y * f64::from(height) - f64::from(view.1)) * scale_y + offset_y;
                draw_cursor(
                    &mut rendered,
                    x,
                    y,
                    &meta.cursor_overlay.sane(),
                    &cursor,
                    inset,
                );
            }
            if meta.camera.is_some() {
                draw_camera_bubble(
                    &mut rendered,
                    meta,
                    recording_dir,
                    frame.t_ms,
                    &meta.camera_overlay.sane(),
                );
            }
        }

        let path = out_dir.join(format!("frame_{index:06}.jpg"));
        let encoder = jpeg_encoder::Encoder::new_file(&path, 88)
            .map_err(|error| CaptureError::Backend(error.to_string()))?;
        encoder
            .encode(
                rendered.as_raw(),
                rendered.width() as u16,
                rendered.height() as u16,
                jpeg_encoder::ColorType::Rgba,
            )
            .map_err(|error| CaptureError::Backend(error.to_string()))?;
        on_progress(index + 1, frames.len());
    }

    Ok(frames.len())
}

fn crop_rect(
    width: u32,
    height: u32,
    zoom: f64,
    center_x: f64,
    center_y: f64,
) -> (u32, u32, u32, u32) {
    if zoom <= 1.001 {
        return (0, 0, width.max(1), height.max(1));
    }
    let view_w = (f64::from(width) / zoom).clamp(1.0, f64::from(width));
    let view_h = (f64::from(height) / zoom).clamp(1.0, f64::from(height));
    let cx = (center_x * f64::from(width)).clamp(view_w / 2.0, f64::from(width) - view_w / 2.0);
    let cy = (center_y * f64::from(height)).clamp(view_h / 2.0, f64::from(height) - view_h / 2.0);
    let x = (cx - view_w / 2.0)
        .round()
        .clamp(0.0, f64::from(width) - view_w) as u32;
    let y = (cy - view_h / 2.0)
        .round()
        .clamp(0.0, f64::from(height) - view_h) as u32;
    (
        x,
        y,
        view_w.round().clamp(1.0, f64::from(width)) as u32,
        view_h.round().clamp(1.0, f64::from(height)) as u32,
    )
}

fn render_camera(
    source: &RgbaImage,
    zoom: f64,
    center_x: f64,
    center_y: f64,
    width: u32,
    height: u32,
) -> Result<RgbaImage> {
    if zoom <= 1.001 {
        if source.width() == width && source.height() == height {
            return Ok(source.clone());
        }
        return Ok(image::imageops::resize(
            source,
            width.max(1),
            height.max(1),
            image::imageops::FilterType::Triangle,
        ));
    }
    let (x, y, crop_w, crop_h) =
        crop_rect(source.width(), source.height(), zoom, center_x, center_y);
    let source_image = fast_image_resize::images::Image::from_vec_u8(
        source.width(),
        source.height(),
        source.as_raw().clone(),
        fast_image_resize::PixelType::U8x4,
    )
    .map_err(|error| CaptureError::Backend(error.to_string()))?;
    let mut destination =
        fast_image_resize::images::Image::new(width, height, fast_image_resize::PixelType::U8x4);
    let options = fast_image_resize::ResizeOptions::new()
        .crop(
            f64::from(x),
            f64::from(y),
            f64::from(crop_w),
            f64::from(crop_h),
        )
        .resize_alg(fast_image_resize::ResizeAlg::Interpolation(
            fast_image_resize::FilterType::Bilinear,
        ));
    fast_image_resize::Resizer::new()
        .resize(&source_image, &mut destination, Some(&options))
        .map_err(|error| CaptureError::Backend(error.to_string()))?;
    RgbaImage::from_raw(width, height, destination.buffer().to_vec())
        .ok_or_else(|| CaptureError::Backend("cannot build the rendered frame".into()))
}

fn load_background(
    meta: &RecordingMeta,
    recording_dir: &Path,
    config: &BackgroundConfig,
) -> RgbaImage {
    let width = meta.width.max(1);
    let height = meta.height.max(1);
    match image::open(recording_dir.join("background.jpg")) {
        Ok(image) => {
            let image = image.to_rgba8();
            if image.width() == width && image.height() == height {
                image
            } else {
                image::imageops::resize(
                    &image,
                    width,
                    height,
                    image::imageops::FilterType::Triangle,
                )
            }
        }
        Err(_) => RgbaImage::from_pixel(
            width,
            height,
            Rgba([config.color[0], config.color[1], config.color[2], 255]),
        ),
    }
}

fn apply_rounded_alpha(image: &mut RgbaImage, radius: f64) {
    let width = image.width() as f64;
    let height = image.height() as f64;
    let radius = radius.clamp(0.0, width.min(height) / 2.0);
    if radius <= 0.5 {
        return;
    }
    for y in 0..image.height() {
        for x in 0..image.width() {
            if !inside_rounded(x as f64 + 0.5, y as f64 + 0.5, width, height, radius) {
                image.get_pixel_mut(x, y)[3] = 0;
            }
        }
    }
}

fn inside_rounded(x: f64, y: f64, width: f64, height: f64, radius: f64) -> bool {
    let cx = x.clamp(radius, width - radius);
    let cy = y.clamp(radius, height - radius);
    let dx = x - cx;
    let dy = y - cy;
    dx * dx + dy * dy <= radius * radius
}

fn draw_camera_bubble(
    canvas: &mut RgbaImage,
    meta: &RecordingMeta,
    recording_dir: &Path,
    t_ms: u64,
    config: &CameraOverlayConfig,
) {
    if !config.enabled {
        return;
    }
    let Some(capture) = &meta.camera else {
        return;
    };
    if capture.frame_count == 0 {
        return;
    }
    let elapsed = t_ms.saturating_sub(capture.offset_ms);
    let index = ((elapsed as f64 / 1000.0 * f64::from(capture.fps.max(1))).floor() as u32)
        .min(capture.frame_count.saturating_sub(1));
    let path = recording_dir
        .join("camera")
        .join(format!("frame_{:06}.jpg", index + 1));
    let Ok(image) = image::open(path) else {
        return;
    };
    let mut frame = image.to_rgba8();
    if config.mirror {
        frame = image::imageops::flip_horizontal(&frame);
    }

    let width = canvas.width() as f64;
    let height = canvas.height() as f64;
    let diameter = (config.size * width).max(8.0);
    let size = diameter.round().max(1.0) as u32;
    let margin = config.margin * width;
    let x = match config.corner {
        CameraCorner::TopLeft | CameraCorner::BottomLeft => margin,
        CameraCorner::TopRight | CameraCorner::BottomRight => width - margin - diameter,
    };
    let y = match config.corner {
        CameraCorner::TopLeft | CameraCorner::TopRight => margin,
        CameraCorner::BottomLeft | CameraCorner::BottomRight => height - margin - diameter,
    };

    let mut bubble =
        image::imageops::resize(&frame, size, size, image::imageops::FilterType::Triangle);
    let shape_radius = match config.shape {
        CameraShape::Circle => size as f64 / 2.0,
        CameraShape::Rounded => config.radius * size as f64,
    };
    apply_rounded_alpha(&mut bubble, shape_radius);
    image::imageops::overlay(canvas, &bubble, x.round() as i64, y.round() as i64);
}

fn draw_cursor(
    image: &mut RgbaImage,
    cx: f64,
    cy: f64,
    config: &CursorOverlayConfig,
    cursor: &CursorState,
    inset: f64,
) {
    let size = (config.size_px * inset).max(6.0);
    draw_click_effect(image, cx, cy, config, size, cursor.click_strength);
    let scale = size / 26.0 * (1.0 + config.click_bounce * cursor.bounce);

    match config.style {
        CursorStyle::Dot => {
            let radius = (size * 0.28).clamp(2.5, 40.0);
            draw_disc(image, cx, cy, radius + 2.0, [0, 0, 0, 160]);
            draw_disc(image, cx, cy, radius, [255, 255, 255, 240]);
        }
        style => draw_arrow(image, cx, cy, scale, style, cursor.rotation),
    }
}

fn draw_arrow(
    image: &mut RgbaImage,
    cx: f64,
    cy: f64,
    scale: f64,
    style: CursorStyle,
    rotation: f64,
) {
    // Same silhouette as the preview SVG (26 x 34, tip at 2,2).
    const LOCAL: [(f64, f64); 7] = [
        (2.0, 2.0),
        (2.0, 29.0),
        (9.0, 22.0),
        (13.0, 32.0),
        (18.0, 30.0),
        (14.0, 21.0),
        (24.0, 20.0),
    ];
    let cos = rotation.cos();
    let sin = rotation.sin();
    let point = |x: f64, y: f64| {
        let lx = (x - 2.0) * scale;
        let ly = (y - 2.0) * scale;
        (cx + lx * cos - ly * sin, cy + lx * sin + ly * cos)
    };
    let points: Vec<(f64, f64)> = LOCAL.iter().map(|(x, y)| point(*x, *y)).collect();
    let (fill, outline) = match style {
        CursorStyle::Windows11 => ([255, 255, 255, 255], [10, 10, 10, 255]),
        CursorStyle::BoldOutline => ([10, 10, 10, 255], [255, 255, 255, 255]),
        _ => ([10, 10, 10, 255], [255, 255, 255, 255]),
    };
    let outline_width = if style == CursorStyle::BoldOutline {
        4.4 * scale
    } else {
        2.2 * scale
    };

    // Soft drop shadow, then the outline, then the fill on top.
    let shadow: Vec<(f64, f64)> = points.iter().map(|(x, y)| (x + 1.0, y + 2.0)).collect();
    fill_polygon(image, &shadow, [0, 0, 0, 90]);
    stroke_polyline(image, &points, outline_width, outline);
    fill_polygon(image, &points, fill);
}

fn draw_click_effect(
    image: &mut RgbaImage,
    cx: f64,
    cy: f64,
    config: &CursorOverlayConfig,
    size: f64,
    strength: f64,
) {
    if config.click_effect == CursorClickEffect::None || strength <= 0.01 {
        return;
    }
    let reveal = 1.0 - strength;
    let scale = config.click_effect_scale;
    let opacity = config.click_effect_opacity;
    let [r, g, b] = config.click_effect_color;
    let base = size * 1.1;

    match config.click_effect {
        CursorClickEffect::Ring => {
            let radius = (0.45 + reveal * 1.1) * base;
            draw_ring(
                image,
                cx,
                cy,
                radius,
                (size * 0.055).max(1.5),
                [r, g, b, (strength * opacity * 255.0) as u8],
            );
        }
        CursorClickEffect::Ripple => {
            let radius = (0.35 + reveal * 1.3) * base;
            draw_disc(
                image,
                cx,
                cy,
                radius,
                [r, g, b, (strength * opacity * 0.35 * 255.0) as u8],
            );
        }
        CursorClickEffect::Burst => {
            let grow = 0.45 + reveal * 1.15;
            let inner = base * 0.26 * grow * scale;
            let outer = base * 0.9 * grow * scale;
            let color = [r, g, b, (strength * opacity * 255.0) as u8];
            for index in 0..10 {
                let angle =
                    -std::f64::consts::FRAC_PI_2 + index as f64 * std::f64::consts::TAU / 10.0;
                let (sin, cos) = angle.sin_cos();
                let start = (cx + cos * inner, cy + sin * inner);
                let end = (cx + cos * outer, cy + sin * outer);
                draw_thick_line(image, start, end, (size * 0.07).max(1.5), color);
            }
        }
        CursorClickEffect::None => {}
    }
}

fn fill_polygon(image: &mut RgbaImage, points: &[(f64, f64)], color: [u8; 4]) {
    if points.len() < 3 {
        return;
    }
    let min_y = points
        .iter()
        .map(|(_, y)| *y)
        .fold(f64::INFINITY, f64::min)
        .floor()
        .max(0.0) as i64;
    let max_y = points
        .iter()
        .map(|(_, y)| *y)
        .fold(f64::NEG_INFINITY, f64::max)
        .ceil()
        .min(f64::from(image.height())) as i64;
    let mut intersections = Vec::new();
    for y in min_y..max_y {
        let scan = y as f64 + 0.5;
        intersections.clear();
        for index in 0..points.len() {
            let (x0, y0) = points[index];
            let (x1, y1) = points[(index + 1) % points.len()];
            if (y0 <= scan && y1 > scan) || (y1 <= scan && y0 > scan) {
                let t = (scan - y0) / (y1 - y0);
                intersections.push(x0 + (x1 - x0) * t);
            }
        }
        intersections.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        for pair in intersections.as_chunks::<2>().0 {
            let start = pair[0].ceil().max(0.0) as u32;
            let end = pair[1].floor().min(f64::from(image.width()) - 1.0).max(0.0) as u32;
            for x in start..=end {
                blend(image, x, y as u32, color);
            }
        }
    }
}

fn stroke_polyline(image: &mut RgbaImage, points: &[(f64, f64)], width: f64, color: [u8; 4]) {
    for index in 0..points.len() {
        let start = points[index];
        let end = points[(index + 1) % points.len()];
        draw_thick_line(image, start, end, width, color);
    }
}

fn draw_thick_line(
    image: &mut RgbaImage,
    start: (f64, f64),
    end: (f64, f64),
    width: f64,
    color: [u8; 4],
) {
    let dx = end.0 - start.0;
    let dy = end.1 - start.1;
    let length = (dx * dx + dy * dy).sqrt();
    let steps = (length / (width * 0.35).max(0.8)).ceil().max(1.0) as u32;
    for step in 0..=steps {
        let t = step as f64 / steps as f64;
        draw_disc(
            image,
            start.0 + dx * t,
            start.1 + dy * t,
            width / 2.0,
            color,
        );
    }
}

fn draw_disc(image: &mut RgbaImage, cx: f64, cy: f64, radius: f64, color: [u8; 4]) {
    let r = radius.max(0.5);
    let x0 = (cx - r).floor().max(0.0) as i64;
    let x1 = (cx + r).ceil().min(f64::from(image.width())) as i64;
    let y0 = (cy - r).floor().max(0.0) as i64;
    let y1 = (cy + r).ceil().min(f64::from(image.height())) as i64;
    for y in y0..y1 {
        for x in x0..x1 {
            let dx = f64::from(x as u32) + 0.5 - cx;
            let dy = f64::from(y as u32) + 0.5 - cy;
            if dx * dx + dy * dy <= r * r {
                blend(image, x as u32, y as u32, color);
            }
        }
    }
}

fn draw_ring(image: &mut RgbaImage, cx: f64, cy: f64, radius: f64, thickness: f64, color: [u8; 4]) {
    let outer = radius + thickness / 2.0;
    let inner = (radius - thickness / 2.0).max(0.0);
    let x0 = (cx - outer).floor().max(0.0) as i64;
    let x1 = (cx + outer).ceil().min(f64::from(image.width())) as i64;
    let y0 = (cy - outer).floor().max(0.0) as i64;
    let y1 = (cy + outer).ceil().min(f64::from(image.height())) as i64;
    for y in y0..y1 {
        for x in x0..x1 {
            let dx = f64::from(x as u32) + 0.5 - cx;
            let dy = f64::from(y as u32) + 0.5 - cy;
            let distance = (dx * dx + dy * dy).sqrt();
            if distance >= inner && distance <= outer {
                blend(image, x as u32, y as u32, color);
            }
        }
    }
}

/// Alpha-blend one pixel (shared by the polygon and stroke helpers).
fn blend(image: &mut RgbaImage, x: u32, y: u32, color: [u8; 4]) {
    if x >= image.width() || y >= image.height() {
        return;
    }
    let alpha = u16::from(color[3]);
    if alpha == 0 {
        return;
    }
    let pixel = image.get_pixel(x, y);
    let a = 255 - alpha;
    let mix = |foreground: u8, background: u8| -> u8 {
        ((u16::from(foreground) * alpha + u16::from(background) * a) / 255).min(255) as u8
    };
    image.put_pixel(
        x,
        y,
        Rgba([
            mix(color[0], pixel[0]),
            mix(color[1], pixel[1]),
            mix(color[2], pixel[2]),
            pixel[3].max(color[3]),
        ]),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CameraCapture, CaptureSource, CapturedFrame, RecordingMeta, SourceKind};
    use curiorec_effects::{
        AutoZoomConfig, BackgroundMode, CameraCorner, CameraShape, CursorClickEffect,
        CursorOverlayConfig, CursorSample, CursorStyle,
    };

    #[test]
    fn renders_background_inset_and_camera_bubble() {
        let dir = crate::scratch_dir("curiorec-render-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("frames")).unwrap();
        std::fs::create_dir_all(dir.join("camera")).unwrap();
        for index in 0..2 {
            image::RgbImage::from_pixel(320, 180, image::Rgb([30, 60, 90]))
                .save(dir.join("frames").join(format!("frame_{index:06}.jpg")))
                .unwrap();
        }
        image::RgbImage::from_pixel(360, 360, image::Rgb([200, 200, 200]))
            .save(dir.join("camera").join("frame_000001.jpg"))
            .unwrap();

        let meta = RecordingMeta {
            id: "render".into(),
            title: "Render".into(),
            source: CaptureSource {
                id: "monitor:1".into(),
                kind: SourceKind::Monitor,
                title: "Display".into(),
                app_name: None,
                x: 0,
                y: 0,
                width: 320,
                height: 180,
                is_primary: true,
                thumbnail: None,
            },
            width: 320,
            height: 180,
            fps: 30,
            started_at: "2026-01-01T00:00:00Z".into(),
            duration_ms: 66,
            video_offset_ms: 0,
            video: None,
            frames: (0..2)
                .map(|index| CapturedFrame {
                    index,
                    t_ms: u64::from(index) * 33,
                    file: format!("frame_{index:06}.jpg"),
                })
                .collect(),
            cursor: vec![
                CursorSample::new(0, 0.5, 0.5).with_buttons(1),
                CursorSample::new(33, 0.52, 0.51).with_buttons(1),
            ],
            auto_zoom: AutoZoomConfig::default(),
            cursor_overlay: CursorOverlayConfig {
                style: CursorStyle::Windows11,
                click_effect: CursorClickEffect::Burst,
                ..Default::default()
            },
            camera: Some(CameraCapture {
                device: "Test".into(),
                width: 360,
                height: 360,
                fps: 15,
                frame_count: 1,
                offset_ms: 0,
            }),
            microphone: None,
            system_audio: None,
            camera_overlay: CameraOverlayConfig {
                corner: CameraCorner::TopRight,
                shape: CameraShape::Rounded,
                ..Default::default()
            },
            background: BackgroundConfig {
                enabled: true,
                inset: 0.9,
                mode: BackgroundMode::Color,
                color: [12, 12, 12],
                radius: 0.01,
            },
            subtitles: Vec::new(),
            trim: None,
            zoom_segments: None,
            project_path: None,
        };

        let out = dir.join("out");
        let count = render_export_frames(&meta, &dir, &out, true, |_, _| {}).unwrap();
        assert_eq!(count, 2);
        let image = image::open(out.join("frame_000000.jpg")).unwrap();
        assert_eq!((image.width(), image.height()), (320, 180));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
