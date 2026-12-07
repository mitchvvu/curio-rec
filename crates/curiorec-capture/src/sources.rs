//! Enumeration and resolution of capture sources.

use base64::Engine;
use image::{RgbaImage, codecs::jpeg::JpegEncoder, imageops::FilterType};
use serde::{Deserialize, Serialize};

use crate::{CaptureError, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SourceKind {
    Monitor,
    Window,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptureSource {
    pub id: String,
    pub kind: SourceKind,
    pub title: String,
    #[serde(default)]
    pub app_name: Option<String>,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub is_primary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<String>,
}

pub enum SourceHandle {
    Monitor(xcap::Monitor),
    Window(xcap::Window),
}

impl SourceHandle {
    pub fn capture(&self) -> Result<RgbaImage> {
        match self {
            SourceHandle::Monitor(monitor) => an(monitor.capture_image()),
            SourceHandle::Window(window) => an(window.capture_image()),
        }
    }
}

fn an<T>(value: xcap::XCapResult<T>) -> Result<T> {
    value.map_err(|error| CaptureError::Backend(error.to_string()))
}

/// List monitors (always) and visible windows (when `include_windows`), optionally with monitor
/// thumbnails encoded as data URLs.
pub fn list_sources(include_windows: bool, with_thumbnails: bool) -> Result<Vec<CaptureSource>> {
    let mut out = Vec::new();

    let monitors = an(xcap::Monitor::all())?;
    for (index, monitor) in monitors.iter().enumerate() {
        let thumbnail = if with_thumbnails {
            thumbnail(monitor.capture_image().ok())
        } else {
            None
        };
        let name = monitor
            .friendly_name()
            .or_else(|_| monitor.name())
            .unwrap_or_default();
        out.push(CaptureSource {
            id: format!("monitor:{}", an(monitor.id())?),
            kind: SourceKind::Monitor,
            title: if name.trim().is_empty() {
                format!("Display {}", index + 1)
            } else {
                name
            },
            app_name: None,
            x: an(monitor.x())?,
            y: an(monitor.y())?,
            width: an(monitor.width())?,
            height: an(monitor.height())?,
            is_primary: an(monitor.is_primary()).unwrap_or(false),
            thumbnail,
        });
    }

    if include_windows {
        let own_pid = std::process::id();
        let windows = an(xcap::Window::all())?;
        for window in windows.into_iter().take(120) {
            let id = match window.id() {
                Ok(id) => id,
                Err(_) => continue,
            };
            let pid = window.pid().unwrap_or_default();
            if pid == own_pid || window.is_minimized().unwrap_or(false) {
                continue;
            }
            let (width, height) = match (window.width(), window.height()) {
                (Ok(width), Ok(height)) => (width, height),
                _ => continue,
            };
            if width < 160 || height < 120 {
                continue;
            }
            let title = window.title().unwrap_or_default().trim().to_string();
            if title.is_empty() {
                continue;
            }
            let app_name = window.app_name().unwrap_or_default();
            out.push(CaptureSource {
                id: format!("window:{id}"),
                kind: SourceKind::Window,
                title,
                app_name: Some(app_name).filter(|name| !name.is_empty()),
                x: window.x().unwrap_or(0),
                y: window.y().unwrap_or(0),
                width,
                height,
                is_primary: false,
                thumbnail: None,
            });
        }
    }

    Ok(out)
}

/// Resolve a source id such as `monitor:1` or `window:42` to a live handle and its current bounds.
pub fn resolve_source(id: &str) -> Result<(SourceHandle, CaptureSource)> {
    let (kind, raw) = id
        .split_once(':')
        .ok_or_else(|| CaptureError::SourceNotFound(id.to_string()))?;
    let raw_id: u32 = raw
        .parse()
        .map_err(|_| CaptureError::SourceNotFound(id.to_string()))?;

    match kind {
        "monitor" => {
            let monitors = an(xcap::Monitor::all())?;
            let mut found = None;
            for monitor in monitors {
                if monitor.id().ok() == Some(raw_id) {
                    found = Some(monitor);
                    break;
                }
            }
            let monitor = found.ok_or_else(|| CaptureError::SourceNotFound(id.to_string()))?;
            let name = monitor
                .friendly_name()
                .or_else(|_| monitor.name())
                .unwrap_or_default();
            let source = CaptureSource {
                id: id.to_string(),
                kind: SourceKind::Monitor,
                title: name,
                app_name: None,
                x: an(monitor.x())?,
                y: an(monitor.y())?,
                width: an(monitor.width())?,
                height: an(monitor.height())?,
                is_primary: an(monitor.is_primary()).unwrap_or(false),
                thumbnail: None,
            };
            Ok((SourceHandle::Monitor(monitor), source))
        }
        "window" => {
            let windows = an(xcap::Window::all())?;
            let mut found = None;
            for window in windows {
                if window.id().ok() == Some(raw_id) {
                    found = Some(window);
                    break;
                }
            }
            let window = found.ok_or_else(|| CaptureError::SourceNotFound(id.to_string()))?;
            let app_name = window.app_name().unwrap_or_default();
            let source = CaptureSource {
                id: id.to_string(),
                kind: SourceKind::Window,
                title: window.title().unwrap_or_default(),
                app_name: Some(app_name).filter(|name| !name.is_empty()),
                x: window.x().unwrap_or(0),
                y: window.y().unwrap_or(0),
                width: an(window.width())?,
                height: an(window.height())?,
                is_primary: false,
                thumbnail: None,
            };
            Ok((SourceHandle::Window(window), source))
        }
        _ => Err(CaptureError::SourceNotFound(id.to_string())),
    }
}

fn thumbnail(image: Option<RgbaImage>) -> Option<String> {
    let image = image?;
    let width = 360u32;
    let height = (image.height() as f64 * width as f64 / image.width().max(1) as f64)
        .round()
        .max(1.0) as u32;
    let small = image::imageops::resize(&image, width, height, FilterType::Triangle);
    encode_jpeg_base64(&small, 70)
}

pub fn encode_jpeg_base64(image: &RgbaImage, quality: u8) -> Option<String> {
    let rgb = image::DynamicImage::ImageRgba8(image.clone()).to_rgb8();
    let mut bytes = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut bytes, quality);
    encoder
        .encode_image(&image::DynamicImage::ImageRgb8(rgb))
        .ok()?;
    Some(format!(
        "data:image/jpeg;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}
