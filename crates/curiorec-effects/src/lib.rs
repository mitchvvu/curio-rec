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
    /// Zoom windows are capped at this length.
    pub max_segment_ms: u64,
    /// Interaction anchors closer together than this merge into one zoom window
    /// (clamped to 600..6000 ms by the planner).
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
/// Automatic zooms are driven by **interaction activity**, not by raw cursor travel:
///
/// * **Click clusters** are the strongest anchors. A press/release cluster is scored by what the
///   pointer did during and just after it, so text selection and dropdown navigation hold the zoom
///   longer than a plain click.
/// * **Local interactions** are sustained activity runs (pointer speed above `0.10` screen widths
///   per second, or a pressed button) that stay inside a small area for long enough, such as a
///   drag or repeated small movements. Fast travel across the screen covers a large bounding box
///   and deliberately does not zoom.
///
/// Anchors closer together than [`AutoZoomConfig::idle_split_ms`] with nearby centres merge into a
/// single window. Every window gets a lead-in, a hold through its last anchor and a tail, clamped
/// to [`AutoZoomConfig::min_hold_ms`], [`AutoZoomConfig::max_segment_ms`], the recording duration
/// and the next window's lead-in. Separate windows never overlap and keep a cooldown gap, so the
/// camera cannot pump in and out rapidly.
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
    sorted.sort_by_key(|sample| sample.t_ms);

    // The idle gap doubles as the merge window between interaction anchors.
    let idle_gap_ms = cfg.idle_split_ms.clamp(600, 6_000);
    let mut anchors = click_anchors(&sorted, &cfg);
    anchors.extend(local_interaction_anchors(&sorted, idle_gap_ms));
    if anchors.is_empty() {
        return Vec::new();
    }
    anchors.sort_by(|a, b| a.start_ms.cmp(&b.start_ms).then(a.end_ms.cmp(&b.end_ms)));

    let groups = merge_anchor_groups(&anchors, idle_gap_ms);
    build_zoom_windows(&groups, &cfg, duration_ms)
}

/// An interaction worth zooming to, before nearby anchors are merged into windows.
#[derive(Clone, Copy)]
struct ZoomAnchor {
    start_ms: u64,
    end_ms: u64,
    x: f64,
    y: f64,
    /// Relative influence on the merged focus point; clicks use [`AutoZoomConfig::click_weight`].
    weight: f64,
    /// Absolute confidence, only consulted when every weight in a group is zero.
    strength: f64,
}

/// How much of the screen a local interaction may cover (bounding-box diagonal).
const LOCAL_INTERACTION_MAX_DIAGONAL: f64 = 0.55;
/// A local interaction must last at least this long to become an anchor.
const LOCAL_INTERACTION_MIN_DURATION_MS: u64 = 700;
/// Pointer speed (screen widths per second) that counts as interaction activity.
const ACTIVITY_SPEED_WIDTHS_PER_SEC: f64 = 0.10;
/// Presses closer together than this belong to the same click cluster (double/triple click).
const CLICK_CLUSTER_GAP_MS: u64 = 450;
/// Anchor centres closer together than this can merge into one window.
const ANCHOR_MERGE_RADIUS: f64 = 0.30;
/// Neutral time kept between two zoom windows so the camera cannot pump in and out.
const ZOOM_COOLDOWN_MS: u64 = 250;
/// Lead-in before the first interaction anchor.
const AUTO_ZOOM_LEAD_IN_MS: u64 = 500;
/// Tail after the last interaction anchor.
const AUTO_ZOOM_TAIL_MS: u64 = 600;
/// Focus weight of a local interaction relative to a click (clicks default to `click_weight`).
const LOCAL_ANCHOR_WEIGHT: f64 = 1.0;
/// Confidence of a local interaction anchor; always weaker than a classified click.
const LOCAL_ANCHOR_STRENGTH: f64 = 500.0;

fn click_anchors(samples: &[CursorSample], cfg: &AutoZoomConfig) -> Vec<ZoomAnchor> {
    let clicks = detect_clicks(samples);
    if clicks.is_empty() {
        return Vec::new();
    }
    cluster_clicks(&clicks, CLICK_CLUSTER_GAP_MS)
        .into_iter()
        .map(|cluster| ZoomAnchor {
            start_ms: cluster.first_ms,
            end_ms: cluster.release_ms,
            x: cluster.strongest.x,
            y: cluster.strongest.y,
            weight: cfg.click_weight.max(0.0),
            strength: cluster.strongest.strength,
        })
        .collect()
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
    release_ms: u64,
    strongest: ClickCandidate,
}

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
    if let Some(start) = press
        && let Some(last) = samples.last()
    {
        clicks.push(classify_click(samples, start, *last));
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

/// Score a click by what the pointer did during and just after it: text selection and dropdown
/// navigation deserve a longer/stronger zoom than a plain click.
fn classify_click(
    samples: &[CursorSample],
    press: CursorSample,
    release: CursorSample,
) -> ClickCandidate {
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
        if let Some(cluster) = clusters.last_mut()
            && click.t_ms.saturating_sub(cluster.release_ms) <= merge_gap_ms
        {
            cluster.release_ms = cluster.release_ms.max(click.release_ms);
            if click.strength > cluster.strongest.strength {
                cluster.strongest = *click;
            }
            continue;
        }
        clusters.push(ClickCluster {
            first_ms: click.t_ms,
            release_ms: click.release_ms,
            strongest: *click,
        });
    }
    clusters
}

/// Local interaction anchors derived from sustained activity runs.
fn local_interaction_anchors(samples: &[CursorSample], idle_gap_ms: u64) -> Vec<ZoomAnchor> {
    activity_runs(samples, idle_gap_ms)
        .into_iter()
        .filter_map(|(start, end)| {
            let run = &samples[start..=end];
            let first = run.first()?;
            let last = run.last()?;
            let duration = last.t_ms.saturating_sub(first.t_ms);
            if duration < LOCAL_INTERACTION_MIN_DURATION_MS
                || bounding_box_diagonal(run) > LOCAL_INTERACTION_MAX_DIAGONAL
            {
                return None;
            }
            let (x, y) = time_weighted_centroid(run);
            Some(ZoomAnchor {
                start_ms: first.t_ms,
                end_ms: last.t_ms,
                x,
                y,
                weight: LOCAL_ANCHOR_WEIGHT,
                strength: LOCAL_ANCHOR_STRENGTH,
            })
        })
        .collect()
}

/// Sample index ranges where the pointer is actively being used. Neighbouring runs separated by
/// less than `idle_gap_ms` are merged so a brief pause does not split one interaction in two.
fn activity_runs(samples: &[CursorSample], idle_gap_ms: u64) -> Vec<(usize, usize)> {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut open: Option<(usize, usize)> = None;
    for index in 1..samples.len() {
        let previous = samples[index - 1];
        let current = samples[index];
        let dt = current.t_ms.saturating_sub(previous.t_ms);
        let distance = ((current.x - previous.x).powi(2) + (current.y - previous.y).powi(2)).sqrt();
        let speed = if dt == 0 {
            if distance > 0.0 { f64::INFINITY } else { 0.0 }
        } else {
            distance * 1_000.0 / dt as f64
        };
        let active =
            current.buttons != 0 || previous.buttons != 0 || speed > ACTIVITY_SPEED_WIDTHS_PER_SEC;
        if active {
            open = Some(match open {
                Some((start, _)) => (start, index),
                None => (index - 1, index),
            });
        } else if let Some(run) = open.take() {
            runs.push(run);
        }
    }
    if let Some(run) = open {
        runs.push(run);
    }

    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (start, end) in runs {
        if let Some(last) = merged.last_mut() {
            let gap = samples[start].t_ms.saturating_sub(samples[last.1].t_ms);
            if gap < idle_gap_ms {
                last.1 = end;
                continue;
            }
        }
        merged.push((start, end));
    }
    merged
}

fn bounding_box_diagonal(samples: &[CursorSample]) -> f64 {
    let mut min_x = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for sample in samples {
        min_x = min_x.min(sample.x);
        max_x = max_x.max(sample.x);
        min_y = min_y.min(sample.y);
        max_y = max_y.max(sample.y);
    }
    let width = max_x - min_x;
    let height = max_y - min_y;
    (width * width + height * height).sqrt()
}

/// Centroid of the run weighted by how long the pointer spent near each position.
fn time_weighted_centroid(samples: &[CursorSample]) -> (f64, f64) {
    let mut total = 0.0;
    let mut x = 0.0;
    let mut y = 0.0;
    for pair in samples.windows(2) {
        let dt = pair[1].t_ms.saturating_sub(pair[0].t_ms) as f64;
        if dt <= 0.0 {
            continue;
        }
        total += dt;
        x += (pair[0].x + pair[1].x) * 0.5 * dt;
        y += (pair[0].y + pair[1].y) * 0.5 * dt;
    }
    if total > 0.0 {
        (x / total, y / total)
    } else {
        (samples[0].x, samples[0].y)
    }
}

fn group_bounds(group: &[ZoomAnchor]) -> (u64, u64) {
    let mut start = u64::MAX;
    let mut end = 0;
    for anchor in group {
        start = start.min(anchor.start_ms);
        end = end.max(anchor.end_ms);
    }
    (start, end)
}

/// Weighted focus point of a merged anchor group. Clicks carry [`AutoZoomConfig::click_weight`],
/// so they dominate a group that also contains a local interaction.
fn group_focus(group: &[ZoomAnchor]) -> (f64, f64) {
    let mut total = 0.0;
    let mut x = 0.0;
    let mut y = 0.0;
    for anchor in group {
        if anchor.weight > 0.0 {
            total += anchor.weight;
            x += anchor.x * anchor.weight;
            y += anchor.y * anchor.weight;
        }
    }
    if total > 0.0 {
        return (x / total, y / total);
    }
    group
        .iter()
        .max_by(|a, b| a.strength.total_cmp(&b.strength))
        .map(|anchor| (anchor.x, anchor.y))
        .unwrap_or((0.5, 0.5))
}

fn merge_anchor_groups(anchors: &[ZoomAnchor], idle_gap_ms: u64) -> Vec<Vec<ZoomAnchor>> {
    let mut groups: Vec<Vec<ZoomAnchor>> = Vec::new();
    for anchor in anchors {
        if let Some(group) = groups.last_mut() {
            let (_, group_end) = group_bounds(group);
            let gap = anchor.start_ms.saturating_sub(group_end);
            let (focus_x, focus_y) = group_focus(group);
            let distance = ((anchor.x - focus_x).powi(2) + (anchor.y - focus_y).powi(2)).sqrt();
            if gap <= idle_gap_ms && distance <= ANCHOR_MERGE_RADIUS {
                group.push(*anchor);
                continue;
            }
        }
        groups.push(vec![*anchor]);
    }
    groups
}

fn build_zoom_windows(
    groups: &[Vec<ZoomAnchor>],
    cfg: &AutoZoomConfig,
    duration_ms: u64,
) -> Vec<ZoomSegment> {
    let duration = duration_ms.max(1);
    let ramp = cfg.ramp_ms.max(1);
    let lead_in = AUTO_ZOOM_LEAD_IN_MS.max(ramp);
    let tail = AUTO_ZOOM_TAIL_MS.max(ramp);
    let minimum = cfg.min_hold_ms.max(1);
    let mut segments = Vec::new();

    for (index, group) in groups.iter().enumerate() {
        let (first_ms, last_ms) = group_bounds(group);
        let next_start = groups
            .get(index + 1)
            .map(|next| group_bounds(next).0.saturating_sub(lead_in).min(duration));
        let start = first_ms.saturating_sub(lead_in).min(duration);
        let (focus_x, focus_y) = group_focus(group);
        let (center_x, center_y) = clamp_focus(focus_x, focus_y, cfg.target_zoom, cfg.padding);
        // Never run into the next window's lead-in; the cooldown is the neutral stretch that
        // keeps the camera from pumping straight back in.
        let next_limit = next_start
            .map(|next| next.saturating_sub(ZOOM_COOLDOWN_MS))
            .unwrap_or(duration);
        let hard_end = duration
            .min(start.saturating_add(cfg.max_segment_ms))
            .min(next_limit);
        let mut end = last_ms.saturating_add(tail).min(hard_end);
        if end.saturating_sub(start) < minimum {
            end = start.saturating_add(minimum).min(hard_end);
        }
        if end <= start {
            continue;
        }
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

fn clamp_focus(x: f64, y: f64, zoom: f64, padding: f64) -> (f64, f64) {
    let zoom = zoom.max(1.0);
    let half = 0.5 / zoom;
    let margin = padding.clamp(0.0, 0.45) * half;
    let low = (half + margin).min(0.5);
    let high = (1.0 - half - margin).max(0.5);
    (x.clamp(low, high), y.clamp(low, high))
}

/// The virtual camera at `t_ms`: neutral outside zoom windows, eased in and out around them with
/// the cosine ease.
pub fn camera_at(segments: &[ZoomSegment], t_ms: u64, ramp_ms: u64) -> CameraState {
    for segment in segments {
        if t_ms < segment.start_ms || t_ms > segment.end_ms {
            continue;
        }
        let ramp = ramp_ms.max(1);
        let alpha = zoom_alpha(segment, t_ms, ramp);
        if alpha <= 0.0 {
            return CameraState::NEUTRAL;
        }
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
/// A persistent camera centre holds its framing while the pointer stays inside a safe zone; when
/// the pointer leaves it the centre glides to a new target over a fixed pan duration derived from
/// [`AutoZoomConfig::follow_smoothing`]. The glide uses the same cosine ease as the zoom ramp, has
/// no overshoot, and a new target is approached from the centre's current position, so a pan is
/// never interrupted by a jump. Everything is derived deterministically from the cursor track, so
/// the preview, the exported frames and the FilmCraft keyframes agree.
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
        if alpha <= 0.0 {
            return CameraState::NEUTRAL;
        }
        let zoom = lerp(1.0, segment.zoom, alpha);
        if config.follow_cursor {
            // Hold the final framing while the zoom eases out; panning during the exit looks
            // like the camera is fighting the zoom.
            let hold_until = segment.end_ms.saturating_sub(ramp).max(segment.start_ms);
            let (center_x, center_y) =
                follow_camera(segment, samples, t_ms.min(hold_until), config);
            return CameraState {
                center_x: lerp(0.5, center_x, alpha),
                center_y: lerp(0.5, center_y, alpha),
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
    if t_ms <= segment.start_ms || t_ms >= segment.end_ms {
        return 0.0;
    }
    let ramp = ramp.max(1) as f64;
    let ease_in = ease((t_ms - segment.start_ms) as f64 / ramp);
    let ease_out = ease((segment.end_ms - t_ms) as f64 / ramp);
    ease_in.min(ease_out).clamp(0.0, 1.0)
}

/// Fixed glide duration for cursor-follow pans: about 120 ms for a tight camera and 600 ms for a
/// very floaty one.
fn follow_pan_duration_ms(smoothing: f64) -> f64 {
    120.0 + smoothing.clamp(0.0, 1.0) * 480.0
}

const FOLLOW_STEP_MS: f64 = 1000.0 / 60.0;
/// Target changes smaller than this are framing noise and must not restart the glide.
const FOLLOW_TARGET_EPSILON: f64 = 0.0005;

fn follow_camera(
    segment: &ZoomSegment,
    samples: &[CursorSample],
    t_ms: u64,
    config: &AutoZoomConfig,
) -> (f64, f64) {
    let target_time = t_ms.max(segment.start_ms) as f64;
    let pan_ms = follow_pan_duration_ms(config.follow_smoothing);
    let zoom = segment.zoom.max(1.0);
    let mut time = segment.start_ms as f64;
    let mut x = segment.center_x;
    let mut y = segment.center_y;
    let mut from_x = x;
    let mut from_y = y;
    let mut to_x = x;
    let mut to_y = y;
    let mut pan_start = time;

    if let Some((cursor_x, cursor_y)) = cursor_point_at(samples, segment.start_ms) {
        let (target_x, target_y) =
            recenter_focus(x, y, cursor_x, cursor_y, zoom, config.follow_margin);
        to_x = target_x;
        to_y = target_y;
    }

    while time < target_time {
        let next = (time + FOLLOW_STEP_MS).min(target_time);
        let progress = ease((next - pan_start) / pan_ms);
        x = lerp(from_x, to_x, progress);
        y = lerp(from_y, to_y, progress);
        time = next;

        let now = time.round() as u64;
        if let Some((cursor_x, cursor_y)) = cursor_point_at(samples, now) {
            let (target_x, target_y) =
                recenter_focus(x, y, cursor_x, cursor_y, zoom, config.follow_margin);
            if (target_x - to_x).abs() > FOLLOW_TARGET_EPSILON
                || (target_y - to_y).abs() > FOLLOW_TARGET_EPSILON
            {
                from_x = x;
                from_y = y;
                to_x = target_x;
                to_y = target_y;
                pan_start = time;
            }
        }
    }
    (x, y)
}

/// Raw pointer position at `t_ms`. `samples` is the recording's cursor track, which is stored in
/// time order; this avoids re-sorting it on every glide step.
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

fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Cosine ease-in-out: zero velocity at both ends and exactly `0.5` at the midpoint.
///
/// This is a trigonometric curve, deliberately not a cubic Bézier/smoothstep: it gives the zoom
/// and the camera pan a soft, symmetric stop at both ends of the ramp.
fn ease(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    0.5 - 0.5 * (std::f64::consts::PI * t).cos()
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
    fn cursor_follow_retargets_from_the_current_centre() {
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
        // The pointer leaves the right edge, then flips to the left edge in the middle of the pan.
        let samples = moves(&[(0, 1.0, 0.5), (100, 0.0, 0.5), (2_000, 0.0, 0.5)]);
        let before = camera_at_with_cursor(&segments, &samples, 99, &config);
        let after = camera_at_with_cursor(&segments, &samples, 100, &config);
        assert!(
            (after.center_x - before.center_x).abs() < 0.01,
            "a new pan target must continue from the current centre, not jump"
        );

        let settled = camera_at_with_cursor(&segments, &samples, 2_000, &config);
        assert!((settled.center_x - 0.25).abs() < 0.02);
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

    #[test]
    fn local_interaction_zooms_but_cross_screen_travel_does_not() {
        let config = AutoZoomConfig::default();

        // Repeated small movements inside a small area for two seconds: a local interaction, no
        // click involved.
        let mut dwell = Vec::new();
        for step in 0..=20u64 {
            let t = step * 100;
            let x = 0.40 + if step % 2 == 0 { 0.0 } else { 0.03 };
            let y = 0.42 + if step % 3 == 0 { 0.0 } else { 0.02 };
            dwell.push(CursorSample::new(t, x, y));
        }
        let segments = plan_zoom_segments(&dwell, &config);
        assert_eq!(
            segments.len(),
            1,
            "a sustained local interaction must produce exactly one window"
        );
        assert!(segments[0].start_ms < segments[0].end_ms);

        // One fast diagonal traversal: activity, but the bounding box is far too large to be a
        // local interaction, and there is no click.
        let travel = moves(&[
            (0, 0.10, 0.15),
            (150, 0.30, 0.25),
            (300, 0.50, 0.35),
            (450, 0.70, 0.45),
            (600, 0.90, 0.55),
            (750, 0.90, 0.55),
            (900, 0.88, 0.56),
        ]);
        assert!(
            plan_zoom_segments(&travel, &config).is_empty(),
            "fast cross-screen travel must not zoom"
        );
    }

    #[test]
    fn nearby_click_clusters_merge_into_one_window() {
        // Two separate press/release clusters (they are far enough apart to be different clicks)
        // whose centres are close: they must merge into a single zoom window.
        let mut samples = moves(&[
            (0, 0.30, 0.30),
            (120, 0.30, 0.30),
            (900, 0.32, 0.31),
            (1_020, 0.32, 0.31),
            (1_800, 0.32, 0.31),
        ]);
        samples[0].buttons = 1;
        samples[2].buttons = 1;
        let segments = plan_zoom_segments(&samples, &AutoZoomConfig::default());
        assert_eq!(segments.len(), 1);
        assert_eq!(segments[0].start_ms, 0);
        assert!(segments[0].end_ms >= 1_020);
    }

    #[test]
    fn windows_do_not_overlap_and_keep_a_cooldown() {
        let mut samples = moves(&[
            (0, 0.12, 0.12),
            (120, 0.12, 0.12),
            (4_000, 0.88, 0.88),
            (4_120, 0.88, 0.88),
            (8_000, 0.12, 0.88),
            (8_120, 0.12, 0.88),
        ]);
        samples[0].buttons = 1;
        samples[2].buttons = 1;
        samples[4].buttons = 1;
        let segments =
            plan_zoom_segments_with_duration(&samples, &AutoZoomConfig::default(), 12_000);
        assert_eq!(segments.len(), 3);
        for pair in segments.windows(2) {
            assert!(
                pair[0].end_ms < pair[1].start_ms,
                "windows must not overlap"
            );
            assert!(
                pair[0].end_ms + ZOOM_COOLDOWN_MS <= pair[1].start_ms,
                "windows must keep the cooldown gap"
            );
        }
    }

    #[test]
    fn zoom_windows_stay_inside_the_recording_duration() {
        let mut samples = moves(&[
            (0, 0.2, 0.2),
            (1_000, 0.2, 0.2),
            (1_400, 0.2, 0.2),
            (1_500, 0.2, 0.2),
        ]);
        samples[2].buttons = 1;
        let duration = 1_600;
        let segments =
            plan_zoom_segments_with_duration(&samples, &AutoZoomConfig::default(), duration);
        assert_eq!(segments.len(), 1);
        for segment in &segments {
            assert!(segment.start_ms < segment.end_ms);
            assert!(segment.start_ms <= duration);
            assert!(segment.end_ms <= duration);
        }
    }

    #[test]
    fn ease_is_cosine_shaped_with_zero_endpoint_velocity() {
        let steps = 100;
        let mut previous = ease(0.0);
        for step in 1..=steps {
            let value = ease(step as f64 / steps as f64);
            assert!(value >= previous - 1e-12, "ease must be monotonic");
            previous = value;
        }
        assert!((ease(0.5) - 0.5).abs() < 1e-9);

        let start_slope = (ease(1e-4) - ease(0.0)) / 1e-4;
        let end_slope = (ease(1.0) - ease(1.0 - 1e-4)) / 1e-4;
        assert!(start_slope < 0.01, "start slope was {start_slope}");
        assert!(end_slope < 0.01, "end slope was {end_slope}");

        let mid_slope = (ease(0.5 + 1e-4) - ease(0.5 - 1e-4)) / 2e-4;
        assert!(mid_slope > 1.0, "mid slope was {mid_slope}");
    }

    #[test]
    fn camera_ramp_is_symmetric_and_uses_the_cosine_ease() {
        let segments = vec![ZoomSegment {
            start_ms: 0,
            end_ms: 1_000,
            center_x: 0.75,
            center_y: 0.7,
            zoom: 2.0,
        }];
        let ramp = 400;
        let halfway_in = camera_at(&segments, 200, ramp);
        let halfway_out = camera_at(&segments, 800, ramp);
        // ease(0.5) = 0.5, so the ramp is halfway through both zoom and position.
        assert!((halfway_in.zoom - 1.5).abs() < 1e-9);
        assert!((halfway_in.center_x - 0.625).abs() < 1e-9);
        assert!((halfway_in.center_y - 0.6).abs() < 1e-9);
        // The in and out ramps are mirror images.
        assert!((halfway_in.zoom - halfway_out.zoom).abs() < 1e-9);
        assert!((halfway_in.center_x - halfway_out.center_x).abs() < 1e-9);
        assert!((halfway_in.center_y - halfway_out.center_y).abs() < 1e-9);
        // The ramp lands exactly on the neutral state at both window edges.
        assert_eq!(camera_at(&segments, 0, ramp), CameraState::NEUTRAL);
        assert_eq!(camera_at(&segments, 1_000, ramp), CameraState::NEUTRAL);
    }
}
