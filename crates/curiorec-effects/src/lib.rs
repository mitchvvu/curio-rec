//! Recording-native effects: automatic zoom/pan around the cursor, and the cursor overlay.
//!
//! Both effects work on the same normalized coordinate space (0..1 across the captured screen),
//! so a recording keeps its framing when it is rendered at another resolution. The output is
//! plain serde data so the Tauri layer can persist it, preview it in the webview and hand it to
//! the FilmCraft adapter.

use serde::{Deserialize, Serialize};

/// A pointer sample recorded against the capture clock (milliseconds since recording start).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CursorSample {
    pub t_ms: u64,
    /// Normalized position, 0..1 from the left of the captured area.
    pub x: f64,
    /// Normalized position, 0..1 from the top of the captured area.
    pub y: f64,
    /// Bit mask: 1 = left, 2 = right, 4 = middle.
    #[serde(default)]
    pub buttons: u8,
}

impl CursorSample {
    pub fn new(t_ms: u64, x: f64, y: f64) -> Self {
        Self {
            t_ms,
            x: x.clamp(0.0, 1.0),
            y: y.clamp(0.0, 1.0),
            buttons: 0,
        }
    }

    pub fn with_buttons(mut self, buttons: u8) -> Self {
        self.buttons = buttons;
        self
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoZoomConfig {
    pub enabled: bool,
    /// Zoom factor at the busiest moment.
    pub target_zoom: f64,
    /// Fraction of the frame kept as breathing room around the focus.
    pub padding: f64,
    /// Minimum length of an automatically planned zoom window.
    pub min_hold_ms: u64,
    /// Long click clusters are capped at this length.
    pub max_segment_ms: u64,
    /// Clicks closer together than this merge into one zoom window.
    pub idle_split_ms: u64,
    /// Ease-in and ease-out length.
    pub ramp_ms: u64,
    /// How much weight clicks get when the focus point is averaged.
    pub click_weight: f64,
    /// Let the camera pan inside a zoom window so the cursor stays in view.
    #[serde(default = "default_true")]
    pub follow_cursor: bool,
    /// Inset from each edge of the visible frame that holds the camera still
    /// (0.25 = the inner 50% is a safe zone).
    #[serde(default = "default_follow_margin")]
    pub follow_margin: f64,
    /// Damping of the camera pan: 0 = immediate, 1 = soft and floaty.
    #[serde(default = "default_follow_smoothing")]
    pub follow_smoothing: f64,
}

fn default_true() -> bool {
    true
}

fn default_follow_margin() -> f64 {
    0.25
}

fn default_follow_smoothing() -> f64 {
    0.5
}

impl Default for AutoZoomConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            target_zoom: 1.6,
            padding: 0.16,
            min_hold_ms: 500,
            max_segment_ms: 8_000,
            idle_split_ms: 2_500,
            ramp_ms: 420,
            click_weight: 6.0,
            follow_cursor: true,
            follow_margin: 0.25,
            follow_smoothing: 0.5,
        }
    }
}

impl AutoZoomConfig {
    fn sane(&self) -> Self {
        Self {
            enabled: self.enabled,
            target_zoom: self.target_zoom.clamp(1.0, 4.0),
            padding: self.padding.clamp(0.0, 0.45),
            min_hold_ms: self.min_hold_ms.max(1),
            max_segment_ms: self.max_segment_ms.max(500),
            idle_split_ms: self.idle_split_ms.max(100),
            ramp_ms: self.ramp_ms.min(self.max_segment_ms / 2).max(1),
            click_weight: self.click_weight.max(0.0),
            follow_cursor: self.follow_cursor,
            follow_margin: self.follow_margin.clamp(0.0, 0.49),
            follow_smoothing: self.follow_smoothing.clamp(0.0, 1.0),
        }
    }
}

/// A stretch of the timeline where the virtual camera is zoomed in.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ZoomSegment {
    pub start_ms: u64,
    pub end_ms: u64,
    /// Normalized centre of the camera, already clamped to the frame.
    pub center_x: f64,
    pub center_y: f64,
    pub zoom: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraState {
    pub center_x: f64,
    pub center_y: f64,
    pub zoom: f64,
}

impl CameraState {
    pub const NEUTRAL: Self = Self {
        center_x: 0.5,
        center_y: 0.5,
        zoom: 1.0,
    };
}

/// Turns recorded cursor samples into non-overlapping zoom windows.
///
/// Like Recordly, automatic zooms are driven by **clicks**, not by every movement run. Clicks
/// within [`AutoZoomConfig::idle_split_ms`] are clustered; the strongest click in a cluster picks
/// the focus. Each cluster becomes a short zoom with a lead-in, a hold and an exit. Continuous
/// pointer movement with no click produces no automatic zoom, so ordinary cursor travel stays
/// wide while real interactions are emphasised.
pub fn plan_zoom_segments(samples: &[CursorSample], config: &AutoZoomConfig) -> Vec<ZoomSegment> {
    let duration = samples.iter().map(|sample| sample.t_ms).max().unwrap_or(0);
    plan_zoom_segments_with_duration(samples, config, duration)
}

/// [`plan_zoom_segments`] with the recording's full duration (the cursor track can end before
/// the frames do when the pointer rests).
pub fn plan_zoom_segments_with_duration(
    samples: &[CursorSample],
    config: &AutoZoomConfig,
    duration_ms: u64,
) -> Vec<ZoomSegment> {
    let cfg = config.sane();
    if !cfg.enabled || samples.len() < 2 {
        return Vec::new();
    }

    let mut sorted = samples.to_vec();
    sorted.sort_by_key(|s| s.t_ms);
    let clicks = detect_clicks(&sorted);
    if clicks.is_empty() {
        return Vec::new();
    }
    let clusters = cluster_clicks(&clicks, cfg.idle_split_ms.clamp(600, 6_000));
    let ramp = cfg.ramp_ms.max(1);
    let lead_in = AUTO_ZOOM_LEAD_IN_MS.max(ramp);
    let exit = ramp.saturating_add(200).max(400);
    let minimum = cfg.min_hold_ms.max(900);
    let duration = duration_ms.max(1);

    let mut segments = Vec::new();
    for (index, cluster) in clusters.iter().enumerate() {
        let start = cluster.first_ms.saturating_sub(lead_in);
        let hold_until = cluster
            .last_ms
            .saturating_add(ramp)
            .max(cluster.release_ms);
        let next_start = clusters
            .get(index + 1)
            .map(|next| next.first_ms.saturating_sub(lead_in))
            .unwrap_or(duration);
        let limit = next_start.min(duration);
        let mut end = hold_until
            .saturating_add(exit)
            .min(limit)
            .min(start.saturating_add(cfg.max_segment_ms));
        if end.saturating_sub(start) < minimum {
            end = start.saturating_add(minimum).min(limit).min(duration);
        }
        if end <= start {
            continue;
        }
        let (center_x, center_y) = clamp_focus(
            cluster.strongest.x,
            cluster.strongest.y,
            cfg.target_zoom,
            cfg.padding,
        );
        segments.push(ZoomSegment {
            start_ms: start,
            end_ms: end,
            center_x,
            center_y,
            zoom: cfg.target_zoom,
        });
    }

    segments
}

/// A press/release interval derived from the cursor button mask.
#[derive(Clone, Copy)]
struct ClickCandidate {
    t_ms: u64,
    release_ms: u64,
    x: f64,
    y: f64,
    /// Higher is a stronger zoom anchor (double click / text interaction beats a plain click).
    strength: f64,
}

#[derive(Clone, Copy)]
struct ClickCluster {
    first_ms: u64,
    last_ms: u64,
    release_ms: u64,
    strongest: ClickCandidate,
}

const AUTO_ZOOM_LEAD_IN_MS: u64 = 1_000;

fn detect_clicks(samples: &[CursorSample]) -> Vec<ClickCandidate> {
    let mut clicks = Vec::new();
    let mut press: Option<CursorSample> = None;
    for sample in samples {
        let pressed = sample.buttons != 0;
        match press {
            None if pressed => press = Some(*sample),
            Some(start) if !pressed => {
                clicks.push(classify_click(samples, start, *sample));
                press = None;
            }
            _ => {}
        }
    }
    if let Some(start) = press {
        if let Some(last) = samples.last() {
            clicks.push(classify_click(samples, start, *last));
        }
    }

    let boost: Vec<bool> = clicks
        .iter()
        .enumerate()
        .map(|(index, click)| {
            clicks.iter().enumerate().any(|(other, candidate)| {
                other != index
                    && candidate.t_ms.abs_diff(click.t_ms) <= 450
                    && ((candidate.x - click.x).powi(2) + (candidate.y - click.y).powi(2)).sqrt()
                        <= 0.035
            })
        })
        .collect();
    for (index, boosted) in boost.into_iter().enumerate() {
        if boosted {
            clicks[index].strength = clicks[index].strength.max(1_500.0);
        }
    }
    clicks
}

/// Score a click by what the pointer did just after it, mirroring Recordly's interaction kinds:
/// text selection and dropdown navigation deserve a longer/stronger zoom than a plain click.
fn classify_click(samples: &[CursorSample], press: CursorSample, release: CursorSample) -> ClickCandidate {
    let mut strength: f64 = 900.0;
    let drag_duration = release.t_ms.saturating_sub(press.t_ms);
    let drag_x = (release.x - press.x).abs();
    let drag_y = (release.y - press.y).abs();
    if drag_duration >= 200 && drag_x > 0.03 && drag_x > drag_y * 1.8 {
        strength = 1_300.0;
    }

    let after: Vec<&CursorSample> = samples
        .iter()
        .filter(|sample| {
            sample.buttons == 0
                && sample.t_ms > press.t_ms + 100
                && sample.t_ms <= press.t_ms + 2_000
        })
        .collect();
    if after.len() < 3 {
        strength = strength.max(1_100.0);
    } else {
        let mut max_distance = 0.0f64;
        let mut total_x = 0.0f64;
        let mut total_y = 0.0f64;
        for sample in &after {
            max_distance = max_distance
                .max(((sample.x - press.x).powi(2) + (sample.y - press.y).powi(2)).sqrt());
            total_x += (sample.x - press.x).abs();
            total_y += (sample.y - press.y).abs();
        }
        if max_distance < 0.02 {
            strength = strength.max(1_100.0);
        } else if let Some(last) = after.last() {
            let net_y = last.y - press.y;
            if net_y > 0.03 && total_y > total_x * 1.5 {
                strength = strength.max(1_200.0);
            } else if total_x > 0.03 && total_x > total_y * 1.8 {
                strength = strength.max(1_300.0);
            }
        }
    }

    ClickCandidate {
        t_ms: press.t_ms,
        release_ms: release.t_ms.max(press.t_ms),
        x: press.x,
        y: press.y,
        strength,
    }
}

fn cluster_clicks(clicks: &[ClickCandidate], merge_gap_ms: u64) -> Vec<ClickCluster> {
    let mut clusters: Vec<ClickCluster> = Vec::new();
    for click in clicks {
        if let Some(cluster) = clusters.last_mut() {
            if click.t_ms.saturating_sub(cluster.release_ms) <= merge_gap_ms {
                cluster.last_ms = click.t_ms;
                cluster.release_ms = cluster.release_ms.max(click.release_ms);
                if click.strength > cluster.strongest.strength {
                    cluster.strongest = *click;
                }
                continue;
            }
        }
        clusters.push(ClickCluster {
            first_ms: click.t_ms,
            last_ms: click.t_ms,
            release_ms: click.release_ms,
            strongest: *click,
        });
    }
    clusters
}

fn clamp_focus(x: f64, y: f64, zoom: f64, padding: f64) -> (f64, f64) {
    let zoom = zoom.max(1.0);
    let half = 0.5 / zoom;
    let margin = padding.clamp(0.0, 0.45) * half;
    let low = (half + margin).min(0.5);
    let high = (1.0 - half - margin).max(0.5);
    (x.clamp(low, high), y.clamp(low, high))
}

/// The virtual camera at `t_ms`: neutral outside zoom windows, eased in and out around them.
pub fn camera_at(segments: &[ZoomSegment], t_ms: u64, ramp_ms: u64) -> CameraState {
    for segment in segments {
        if t_ms < segment.start_ms || t_ms > segment.end_ms {
            continue;
        }
        let ramp = ramp_ms.max(1);
        let in_alpha = ease((t_ms - segment.start_ms) as f64 / ramp as f64);
        let out_alpha = ease((segment.end_ms.saturating_sub(t_ms)) as f64 / ramp as f64);
        let alpha = in_alpha.min(out_alpha).clamp(0.0, 1.0);
        return CameraState {
            center_x: lerp(0.5, segment.center_x, alpha),
            center_y: lerp(0.5, segment.center_y, alpha),
            zoom: lerp(1.0, segment.zoom, alpha),
        };
    }
    CameraState::NEUTRAL
}

/// The virtual camera with cursor following.
///
/// A persistent camera centre holds its framing while the pointer stays inside a safe zone, then
/// pans with spring damping when the pointer leaves it. The position is derived deterministically
/// from the cursor track, so the preview, the exported frames and the FilmCraft keyframes agree.
pub fn camera_at_with_cursor(
    segments: &[ZoomSegment],
    samples: &[CursorSample],
    t_ms: u64,
    config: &AutoZoomConfig,
) -> CameraState {
    for segment in segments {
        if t_ms < segment.start_ms || t_ms > segment.end_ms {
            continue;
        }
        let ramp = config.ramp_ms.max(1);
        let alpha = zoom_alpha(segment, t_ms, ramp);
        let zoom = lerp(1.0, segment.zoom, alpha);
        if config.follow_cursor && zoom > 1.001 {
            // Hold the final framing while the zoom eases out; panning during the exit looks
            // like the camera is fighting the zoom.
            let hold_until = segment.end_ms.saturating_sub(ramp);
            let (center_x, center_y) =
                follow_camera(segment, samples, t_ms.min(hold_until), config, ramp);
            return CameraState {
                center_x,
                center_y,
                zoom,
            };
        }
        return CameraState {
            center_x: lerp(0.5, segment.center_x, alpha),
            center_y: lerp(0.5, segment.center_y, alpha),
            zoom,
        };
    }
    CameraState::NEUTRAL
}

fn zoom_alpha(segment: &ZoomSegment, t_ms: u64, ramp: u64) -> f64 {
    let in_alpha = ease((t_ms.saturating_sub(segment.start_ms)) as f64 / ramp as f64);
    let out_alpha = ease((segment.end_ms.saturating_sub(t_ms)) as f64 / ramp as f64);
    in_alpha.min(out_alpha).clamp(0.0, 1.0)
}

/// Spring parameters modelled on Recordly's zoom smoothness mapping: 0 locks the camera to the
/// pointer, higher values add mass and lower stiffness for a heavier glide.
struct FollowSpring {
    stiffness: f64,
    damping: f64,
    mass: f64,
}

fn follow_spring(smoothing: f64) -> FollowSpring {
    let clamped = smoothing.clamp(0.0, 1.0);
    if clamped <= 0.0 {
        return FollowSpring {
            stiffness: 1_000.0,
            damping: 100.0,
            mass: 1.0,
        };
    }
    let scaled = clamped * 2.0;
    FollowSpring {
        stiffness: 100.0 / scaled,
        damping: 21.0,
        mass: scaled,
    }
}

const FOLLOW_STEP_MS: f64 = 1000.0 / 60.0;

fn follow_camera(
    segment: &ZoomSegment,
    samples: &[CursorSample],
    t_ms: u64,
    config: &AutoZoomConfig,
    ramp: u64,
) -> (f64, f64) {
    let target_time = t_ms.max(segment.start_ms) as f64;
    let mut time = segment.start_ms as f64;
    let mut x = segment.center_x;
    let mut y = segment.center_y;
    let mut vx = 0.0;
    let mut vy = 0.0;
    let spring = follow_spring(config.follow_smoothing);

    while time < target_time {
        let next = (time + FOLLOW_STEP_MS).min(target_time);
        let dt = ((next - time) / 1000.0).clamp(0.001, 0.08);
        let zoom = lerp(
            1.0,
            segment.zoom,
            zoom_alpha(segment, next.round() as u64, ramp),
        );
        if let Some((cursor_x, cursor_y)) = cursor_point_at(samples, next.round() as u64) {
            let (target_x, target_y) =
                recenter_focus(x, y, cursor_x, cursor_y, zoom, config.follow_margin);
            let (next_x, next_vx) = spring_step(x, vx, target_x, dt, &spring);
            let (next_y, next_vy) = spring_step(y, vy, target_y, dt, &spring);
            x = next_x;
            y = next_y;
            vx = next_vx;
            vy = next_vy;
        }
        time = next;
    }
    (x, y)
}

/// Raw pointer position at `t_ms`. `samples` is the recording's cursor track, which is stored in
/// time order; this avoids re-sorting it on every spring step.
fn cursor_point_at(samples: &[CursorSample], t_ms: u64) -> Option<(f64, f64)> {
    if samples.is_empty() || t_ms < samples[0].t_ms {
        return None;
    }
    let index = samples.partition_point(|sample| sample.t_ms <= t_ms);
    let prev = samples[index.saturating_sub(1)];
    let next = samples.get(index).copied().unwrap_or(prev);
    let span = next.t_ms.saturating_sub(prev.t_ms);
    let t = if span == 0 {
        1.0
    } else {
        (t_ms - prev.t_ms) as f64 / span as f64
    };
    Some((lerp(prev.x, next.x, t), lerp(prev.y, next.y, t)))
}

/// The safe-zone rule: keep the current centre while the pointer is inside the inner part of the
/// visible frame; otherwise the target becomes the pointer position.
fn recenter_focus(
    camera_x: f64,
    camera_y: f64,
    cursor_x: f64,
    cursor_y: f64,
    zoom: f64,
    safe_ratio: f64,
) -> (f64, f64) {
    let zoom = zoom.max(1.0);
    let half = 0.5 / zoom;
    let inset = (1.0 / zoom) * safe_ratio.clamp(0.0, 0.49);
    let mut x = camera_x;
    let mut y = camera_y;
    if cursor_x < camera_x - half + inset || cursor_x > camera_x + half - inset {
        x = cursor_x;
    }
    if cursor_y < camera_y - half + inset || cursor_y > camera_y + half - inset {
        y = cursor_y;
    }
    clamp_focus(x, y, zoom, 0.0)
}

fn spring_step(
    value: f64,
    velocity: f64,
    target: f64,
    dt: f64,
    spring: &FollowSpring,
) -> (f64, f64) {
    if (target - value).abs() <= 0.0005 && velocity.abs() <= 0.02 {
        return (target, 0.0);
    }
    let acceleration = (target - value) * spring.stiffness / spring.mass
        - velocity * spring.damping / spring.mass;
    let mut next_velocity = velocity + acceleration * dt;
    let mut next = value + next_velocity * dt;
    if (value <= target && next > target) || (value >= target && next < target) {
        next = target;
        next_velocity = 0.0;
    }
    (next, next_velocity)
}

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

fn ease(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Pointer artwork used by the rendered cursor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CursorStyle {
    #[default]
    Macos,
    Windows11,
    BoldOutline,
    Dot,
}

/// The animation drawn around the pointer when a button is pressed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CursorClickEffect {
    None,
    #[default]
    Ring,
    Ripple,
    Burst,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CursorOverlayConfig {
    pub enabled: bool,
    /// Pointer height in output pixels at 100% scale.
    pub size_px: f64,
    /// Legacy switch kept for older recording files.
    pub highlight: bool,
    /// Hide the pointer after it has not moved for this long.
    pub hide_when_idle_ms: Option<u64>,
    /// Smoothing factor for the interpolated position: 0 = none, 1 = hold.
    pub smoothing: f64,
    pub style: CursorStyle,
    pub click_effect: CursorClickEffect,
    pub click_effect_color: [u8; 3],
    pub click_effect_scale: f64,
    pub click_effect_opacity: f64,
    pub click_effect_duration_ms: u64,
    /// Extra scale at a click, e.g. 0.25 = 1.25×.
    pub click_bounce: f64,
    pub click_bounce_duration_ms: u64,
    /// Cursor sway from movement, 0 = none.
    pub sway: f64,
}

impl Default for CursorOverlayConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            size_px: 28.0,
            highlight: true,
            hide_when_idle_ms: Some(2_500),
            smoothing: 0.35,
            style: CursorStyle::Macos,
            click_effect: CursorClickEffect::Ring,
            click_effect_color: [255, 106, 74],
            click_effect_scale: 1.0,
            click_effect_opacity: 1.0,
            click_effect_duration_ms: 600,
            click_bounce: 0.25,
            click_bounce_duration_ms: 230,
            sway: 0.3,
        }
    }
}

impl CursorOverlayConfig {
    pub fn sane(self) -> Self {
        Self {
            enabled: self.enabled,
            size_px: self.size_px.clamp(8.0, 120.0),
            highlight: self.highlight,
            hide_when_idle_ms: self.hide_when_idle_ms,
            smoothing: self.smoothing.clamp(0.0, 1.0),
            style: self.style,
            click_effect: self.click_effect,
            click_effect_color: self.click_effect_color,
            click_effect_scale: self.click_effect_scale.clamp(0.25, 3.0),
            click_effect_opacity: self.click_effect_opacity.clamp(0.0, 1.0),
            click_effect_duration_ms: self.click_effect_duration_ms.clamp(120, 2_000),
            click_bounce: self.click_bounce.clamp(0.0, 2.0),
            click_bounce_duration_ms: self.click_bounce_duration_ms.clamp(60, 600),
            sway: self.sway.clamp(0.0, 2.0),
        }
    }
}

/// Which corner the webcam bubble sits in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CameraCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
}

/// Bubble outline.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CameraShape {
    #[default]
    Circle,
    Rounded,
}

/// How the webcam bubble is drawn above the screen recording.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CameraOverlayConfig {
    pub enabled: bool,
    pub corner: CameraCorner,
    /// Bubble diameter as a fraction of the output frame width.
    pub size: f64,
    /// Distance from the frame edge as a fraction of the output frame width.
    pub margin: f64,
    /// Mirror the webcam horizontally (the usual selfie view).
    pub mirror: bool,
    pub shape: CameraShape,
    /// Corner radius as a fraction of the bubble diameter (rounded rectangles).
    pub radius: f64,
}

impl Default for CameraOverlayConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            corner: CameraCorner::BottomRight,
            size: 0.16,
            margin: 0.035,
            mirror: true,
            shape: CameraShape::Circle,
            radius: 0.18,
        }
    }
}

impl CameraOverlayConfig {
    pub fn sane(self) -> Self {
        Self {
            enabled: self.enabled,
            corner: self.corner,
            size: self.size.clamp(0.06, 0.4),
            margin: self.margin.clamp(0.0, 0.15),
            mirror: self.mirror,
            shape: self.shape,
            radius: self.radius.clamp(0.0, 0.5),
        }
    }
}

/// Style of the frame behind the screen recording.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BackgroundMode {
    #[default]
    Blur,
    Color,
}

/// The styled background and the inset screen picture.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BackgroundConfig {
    pub enabled: bool,
    /// Fraction of the output frame the screen picture occupies (0.9 = 90%).
    pub inset: f64,
    pub mode: BackgroundMode,
    /// sRGB colour for [`BackgroundMode::Color`].
    pub color: [u8; 3],
    /// Corner radius as a fraction of the inset picture's width.
    pub radius: f64,
}

impl Default for BackgroundConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            inset: 0.9,
            mode: BackgroundMode::Blur,
            color: [24, 24, 24],
            radius: 0.012,
        }
    }
}

impl BackgroundConfig {
    pub fn sane(self) -> Self {
        Self {
            enabled: self.enabled,
            inset: self.inset.clamp(0.5, 1.0),
            mode: self.mode,
            color: self.color,
            radius: self.radius.clamp(0.0, 0.08),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CursorState {
    pub x: f64,
    pub y: f64,
    pub visible: bool,
    /// 1 at a button press, decaying over the click effect duration.
    pub click_strength: f64,
    /// 1 at a button press, decaying over the click bounce duration.
    pub bounce: f64,
    /// Sway rotation in radians, driven by pointer velocity.
    pub rotation: f64,
}

/// Cursor position and click pulse at `t_ms`, interpolating between recorded samples.
pub fn cursor_at(
    samples: &[CursorSample],
    t_ms: u64,
    config: &CursorOverlayConfig,
) -> Option<CursorState> {
    if !config.enabled || samples.is_empty() {
        return None;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by_key(|s| s.t_ms);

    let last = sorted[sorted.len() - 1].t_ms;
    if t_ms < sorted[0].t_ms
        || t_ms > last.saturating_add(config.hide_when_idle_ms.unwrap_or(u64::MAX))
    {
        return None;
    }

    let index = sorted.partition_point(|s| s.t_ms <= t_ms);
    let (prev, next) = match index {
        0 => (sorted[0], sorted[0]),
        i if i >= sorted.len() => (sorted[sorted.len() - 1], sorted[sorted.len() - 1]),
        i => (sorted[i - 1], sorted[i]),
    };
    let span = next.t_ms.saturating_sub(prev.t_ms);
    let raw_t = if span == 0 {
        1.0
    } else {
        (t_ms - prev.t_ms) as f64 / span as f64
    };
    let smooth_t = lerp(raw_t, ease(raw_t), config.smoothing.clamp(0.0, 1.0));
    let x = lerp(prev.x, next.x, smooth_t);
    let y = lerp(prev.y, next.y, smooth_t);

    let idle_limit = config.hide_when_idle_ms.unwrap_or(u64::MAX);
    let last_move = sorted
        .iter()
        .rev()
        .find(|s| s.t_ms <= t_ms && s.buttons == 0)
        .map(|s| s.t_ms)
        .unwrap_or(0);
    let visible = t_ms.saturating_sub(last_move) <= idle_limit;

    let press = sorted
        .iter()
        .filter(|s| s.t_ms <= t_ms && s.buttons != 0)
        .max_by_key(|s| s.t_ms);
    let (click_strength, bounce) = press
        .map(|sample| {
            let age = t_ms.saturating_sub(sample.t_ms);
            let effect_duration = config.click_effect_duration_ms.max(1);
            let bounce_duration = config.click_bounce_duration_ms.max(1);
            let effect = if age < effect_duration {
                1.0 - age as f64 / effect_duration as f64
            } else {
                0.0
            };
            let bounce = if age < bounce_duration {
                1.0 - age as f64 / bounce_duration as f64
            } else {
                0.0
            };
            (effect, bounce)
        })
        .unwrap_or((0.0, 0.0));

    let dt = span as f64 / 1000.0;
    let dx = next.x - prev.x;
    let dy = next.y - prev.y;
    let distance = (dx * dx + dy * dy).sqrt();
    let rotation = if config.sway > 0.0 && distance > 0.0001 && dt > 0.0 {
        let speed_factor = (distance / dt / 2.0).clamp(0.0, 1.0);
        let direction = ((dx + dy * 0.65) / distance).clamp(-1.0, 1.0);
        direction * speed_factor * (std::f64::consts::PI / 18.0) * config.sway
    } else {
        0.0
    };

    Some(CursorState {
        x,
        y,
        visible,
        click_strength,
        bounce,
        rotation,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moves(times: &[(u64, f64, f64)]) -> Vec<CursorSample> {
        times
            .iter()
            .map(|(t, x, y)| CursorSample::new(*t, *x, *y))
            .collect()
    }

    #[test]
    fn a_steady_click_creates_a_zoom_window() {
        let mut samples = moves(&[
            (0, 0.2, 0.2),
            (200, 0.21, 0.2),
            (400, 0.2, 0.21),
            (600, 0.2, 0.2),
        ]);
        samples[2].buttons = 1;
        let segments = plan_zoom_segments(&samples, &AutoZoomConfig::default());
        assert_eq!(segments.len(), 1);
        assert!(segments[0].zoom > 1.0);
        assert!(segments[0].start_ms < segments[0].end_ms);
    }

    #[test]
    fn clicks_far_apart_become_separate_zooms() {
        let mut samples = moves(&[
            (0, 0.2, 0.2),
            (300, 0.2, 0.2),
            (1_200, 0.2, 0.2),
            (5_000, 0.8, 0.8),
            (5_300, 0.8, 0.8),
            (6_200, 0.8, 0.8),
        ]);
        samples[0].buttons = 1;
        samples[3].buttons = 1;
        let segments = plan_zoom_segments(&samples, &AutoZoomConfig::default());
        assert_eq!(segments.len(), 2);
        assert!(segments[0].end_ms <= segments[1].start_ms);
    }

    #[test]
    fn nearby_clicks_merge_into_one_zoom() {
        let mut samples = moves(&[
            (0, 0.2, 0.2),
            (100, 0.2, 0.2),
            (500, 0.21, 0.2),
            (600, 0.21, 0.2),
            (1_200, 0.21, 0.2),
        ]);
        samples[0].buttons = 1;
        samples[2].buttons = 1;
        let segments = plan_zoom_segments(&samples, &AutoZoomConfig::default());
        assert_eq!(segments.len(), 1);
    }

    #[test]
    fn continuous_movement_without_clicks_is_not_zoomed() {
        let samples = moves(&[
            (0, 0.1, 0.1),
            (200, 0.3, 0.2),
            (400, 0.5, 0.3),
            (600, 0.7, 0.4),
            (800, 0.9, 0.5),
        ]);
        assert!(plan_zoom_segments(&samples, &AutoZoomConfig::default()).is_empty());
    }

    #[test]
    fn centre_stays_inside_the_frame() {
        let mut samples = moves(&[
            (0, 0.0, 0.0),
            (200, 0.0, 0.0),
            (400, 0.0, 0.0),
            (600, 0.0, 0.0),
        ]);
        samples[1].buttons = 1;
        let segments = plan_zoom_segments(
            &samples,
            &AutoZoomConfig {
                padding: 0.0,
                target_zoom: 2.0,
                ..Default::default()
            },
        );
        let segment = segments[0];
        assert!(segment.center_x >= 0.25 && segment.center_x <= 0.75);
        assert!(segment.center_y >= 0.25 && segment.center_y <= 0.75);
    }

    #[test]
    fn camera_eases_in_and_returns_to_neutral() {
        let segments = vec![ZoomSegment {
            start_ms: 1_000,
            end_ms: 2_000,
            center_x: 0.7,
            center_y: 0.6,
            zoom: 2.0,
        }];
        assert_eq!(camera_at(&segments, 0, 400), CameraState::NEUTRAL);
        let inside = camera_at(&segments, 1_500, 400);
        assert!(inside.zoom > 1.9);
        assert!((inside.center_x - 0.7).abs() < 0.01);
        let edge = camera_at(&segments, 1_000, 400);
        assert!((edge.zoom - 1.0).abs() < 0.01);
    }

    #[test]
    fn cursor_follow_pans_only_after_the_dead_zone() {
        let segments = vec![ZoomSegment {
            start_ms: 0,
            end_ms: 4_000,
            center_x: 0.5,
            center_y: 0.5,
            zoom: 2.0,
        }];
        let center = AutoZoomConfig {
            ramp_ms: 1,
            follow_margin: 0.2,
            ..Default::default()
        };
        let near_center = moves(&[(0, 0.55, 0.5), (2_000, 0.55, 0.5)]);
        let state = camera_at_with_cursor(&segments, &near_center, 2_000, &center);
        assert!((state.center_x - 0.5).abs() < 0.01);

        let at_edge = moves(&[(0, 0.95, 0.5), (2_000, 0.95, 0.5)]);
        let state = camera_at_with_cursor(&segments, &at_edge, 2_000, &center);
        assert!(state.center_x > 0.65);
        assert!(state.center_x <= 0.75);
    }

    #[test]
    fn cursor_follow_is_damped_not_instant() {
        let segments = vec![ZoomSegment {
            start_ms: 0,
            end_ms: 4_000,
            center_x: 0.5,
            center_y: 0.5,
            zoom: 2.0,
        }];
        let config = AutoZoomConfig {
            ramp_ms: 1,
            follow_margin: 0.2,
            follow_smoothing: 0.5,
            ..Default::default()
        };
        let samples = moves(&[(0, 1.0, 0.5), (1_000, 1.0, 0.5)]);
        let early = camera_at_with_cursor(&segments, &samples, 100, &config);
        assert!(early.center_x > 0.5);
        assert!(early.center_x < 0.72);

        let settled = camera_at_with_cursor(&segments, &samples, 1_200, &config);
        assert!((settled.center_x - 0.75).abs() < 0.02);
    }

    #[test]
    fn cursor_hides_after_idle() {
        let samples = moves(&[(0, 0.1, 0.1), (100, 0.2, 0.2)]);
        let config = CursorOverlayConfig::default();
        let state = cursor_at(&samples, 200, &config).unwrap();
        assert!(state.visible);
        assert!(cursor_at(&samples, 10_000, &config).is_none());
    }

    #[test]
    fn disabled_config_has_no_effects() {
        let mut samples = moves(&[(0, 0.1, 0.1), (100, 0.2, 0.2), (300, 0.2, 0.2)]);
        samples[0].buttons = 1;
        let segments = plan_zoom_segments(
            &samples,
            &AutoZoomConfig {
                enabled: false,
                ..Default::default()
            },
        );
        assert!(segments.is_empty());
        let cursor = cursor_at(
            &samples,
            100,
            &CursorOverlayConfig {
                enabled: false,
                ..Default::default()
            },
        );
        assert!(cursor.is_none());
    }

    #[test]
    fn empty_input_is_safe() {
        assert!(plan_zoom_segments(&[], &AutoZoomConfig::default()).is_empty());
        assert!(cursor_at(&[], 0, &CursorOverlayConfig::default()).is_none());
    }
}
