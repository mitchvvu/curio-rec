import type { CursorOverlayConfig, CursorSample, ZoomSegment } from "./api";

export function formatDuration(ms: number): string {
  const total = Math.max(0, Math.round(ms / 1000));
  const minutes = Math.floor(total / 60);
  const seconds = total % 60;
  return `${minutes}:${String(seconds).padStart(2, "0")}`;
}

export function formatTimer(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const minutes = Math.floor(total / 60);
  const seconds = total % 60;
  const tenths = Math.floor((ms % 1000) / 100);
  return `${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}.${tenths}`;
}

/// Backend recordings are named "Recording <time>"; display the localized prefix without
/// renaming the folder or project that already references that title.
export function localizedTitle(title: string, prefix: string): string {
  return title.startsWith("Recording ") ? `${prefix} ${title.slice("Recording ".length)}` : title;
}

/// `HH:MM:SS,mmm`, the SRT timecode format.
export function formatTimecode(ms: number): string {
  const value = Math.max(0, Math.round(ms));
  const hours = Math.floor(value / 3_600_000);
  const minutes = Math.floor((value % 3_600_000) / 60_000);
  const seconds = Math.floor((value % 60_000) / 1000);
  const millis = value % 1000;
  const pad = (part: number, width = 2) => String(part).padStart(width, "0");
  return `${pad(hours)}:${pad(minutes)}:${pad(seconds)},${pad(millis, 3)}`;
}

/// Parse `HH:MM:SS,mmm`, `MM:SS,mmm` or plain milliseconds. Returns `null` for invalid input.
export function parseTimecode(value: string): number | null {
  const text = value.trim();
  if (!text) return null;
  if (/^\d+$/.test(text)) return Number(text);
  const match = text.match(/^(?:(\d+):)?(\d{1,2}):(\d{1,2})(?:[,.](\d{1,3}))?$/);
  if (!match) return null;
  const hours = Number(match[1] ?? 0);
  const minutes = Number(match[2]);
  const seconds = Number(match[3]);
  const millis = Number((match[4] ?? "").padEnd(3, "0"));
  return ((hours * 60 + minutes) * 60 + seconds) * 1000 + millis;
}

export function formatDate(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "";
  return date.toLocaleDateString(undefined, { month: "short", day: "numeric" }) +
    " · " + date.toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
}

export interface Camera {
  centerX: number;
  centerY: number;
  zoom: number;
}

const NEUTRAL: Camera = { centerX: 0.5, centerY: 0.5, zoom: 1 };

function ease(t: number): number {
  const x = Math.min(1, Math.max(0, t));
  return x * x * (3 - 2 * x);
}

function lerp(a: number, b: number, t: number): number {
  return a + (b - a) * t;
}

interface FollowSpring {
  stiffness: number;
  damping: number;
  mass: number;
}

const FOLLOW_STEP_MS = 1000 / 60;

function followSpring(smoothing: number): FollowSpring {
  const clamped = Math.min(1, Math.max(0, smoothing));
  if (clamped <= 0) {
    return { stiffness: 1000, damping: 100, mass: 1 };
  }
  const scaled = clamped * 2;
  return { stiffness: 100 / scaled, damping: 21, mass: scaled };
}

function zoomAlpha(segment: ZoomSegment, tMs: number, rampMs: number): number {
  const ramp = Math.max(1, rampMs);
  const inAlpha = ease((tMs - segment.startMs) / ramp);
  const outAlpha = ease((segment.endMs - tMs) / ramp);
  return Math.min(inAlpha, outAlpha);
}

/// Persistent safe-zone camera with spring damping, mirroring the Rust planner/export.
function followFocus(
  segment: ZoomSegment,
  samples: CursorSample[],
  tMs: number,
  rampMs: number,
  margin: number,
  smoothing: number,
): { x: number; y: number } {
  const end = Math.max(segment.startMs, tMs);
  let time = segment.startMs;
  let x = segment.centerX;
  let y = segment.centerY;
  let vx = 0;
  let vy = 0;
  const spring = followSpring(smoothing);

  while (time < end) {
    const next = Math.min(end, time + FOLLOW_STEP_MS);
    const dt = Math.min(0.08, Math.max(0.001, (next - time) / 1000));
    const zoom = lerp(1, segment.zoom, zoomAlpha(segment, next, rampMs));
    const cursor = cursorPositionAt(samples, next);
    if (cursor) {
      const target = recenterFocus(x, y, cursor.x, cursor.y, zoom, margin);
      const steppedX = springStep(x, vx, target.x, dt, spring);
      const steppedY = springStep(y, vy, target.y, dt, spring);
      x = steppedX.value;
      vx = steppedX.velocity;
      y = steppedY.value;
      vy = steppedY.velocity;
    }
    time = next;
  }
  return { x, y };
}

function recenterFocus(
  cameraX: number,
  cameraY: number,
  cursorX: number,
  cursorY: number,
  zoom: number,
  margin: number,
): { x: number; y: number } {
  const scale = Math.max(1, zoom);
  const half = 0.5 / scale;
  const inset = (1 / scale) * Math.min(0.49, Math.max(0, margin));
  let x = cameraX;
  let y = cameraY;
  if (cursorX < cameraX - half + inset || cursorX > cameraX + half - inset) {
    x = cursorX;
  }
  if (cursorY < cameraY - half + inset || cursorY > cameraY + half - inset) {
    y = cursorY;
  }
  return {
    x: Math.min(1 - half, Math.max(half, x)),
    y: Math.min(1 - half, Math.max(half, y)),
  };
}

function springStep(
  value: number,
  velocity: number,
  target: number,
  dt: number,
  spring: FollowSpring,
): { value: number; velocity: number } {
  if (Math.abs(target - value) <= 0.0005 && Math.abs(velocity) <= 0.02) {
    return { value: target, velocity: 0 };
  }
  const acceleration =
    ((target - value) * spring.stiffness) / spring.mass -
    (velocity * spring.damping) / spring.mass;
  let nextVelocity = velocity + acceleration * dt;
  let next = value + nextVelocity * dt;
  if (
    (value <= target && next > target) ||
    (value >= target && next < target)
  ) {
    next = target;
    nextVelocity = 0;
  }
  return { value: next, velocity: nextVelocity };
}

/// The camera used by the preview: zoom envelope plus damped cursor following.
export function cameraAtWithFollow(
  segments: ZoomSegment[],
  samples: CursorSample[],
  tMs: number,
  rampMs: number,
  margin: number,
  smoothing: number,
  enabled: boolean,
): Camera {
  const ramp = Math.max(1, rampMs);
  for (const segment of segments) {
    if (tMs < segment.startMs || tMs > segment.endMs) continue;
    const alpha = zoomAlpha(segment, tMs, ramp);
    const zoom = lerp(1, segment.zoom, alpha);
    if (enabled && zoom > 1.001) {
      const holdUntil = Math.max(segment.startMs, segment.endMs - ramp);
      const focus = followFocus(
        segment,
        samples,
        Math.min(tMs, holdUntil),
        ramp,
        margin,
        smoothing,
      );
      return { centerX: focus.x, centerY: focus.y, zoom };
    }
    return {
      centerX: lerp(0.5, segment.centerX, alpha),
      centerY: lerp(0.5, segment.centerY, alpha),
      zoom,
    };
  }
  return NEUTRAL;
}

/// Raw pointer position at `tMs`, independent of the cursor overlay's visibility settings.
export function cursorPositionAt(
  samples: CursorSample[],
  tMs: number,
): { x: number; y: number } | null {
  if (samples.length === 0) return null;
  // The recording keeps the cursor track in time order; a binary search keeps each spring
  // sub-step cheap instead of re-sorting the whole track.
  if (tMs < samples[0].tMs) return null;
  let low = 0;
  let high = samples.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    if (samples[middle].tMs <= tMs) low = middle + 1;
    else high = middle;
  }
  const prev = samples[Math.max(0, low - 1)];
  const next = samples[Math.min(samples.length - 1, low)];
  const span = next.tMs - prev.tMs;
  // Raw interpolation; the camera spring provides the damping. Smoothing here as well would
  // make the camera feel laggy and muddy the safe-zone boundary.
  const raw = span === 0 ? 1 : (tMs - prev.tMs) / span;
  return { x: lerp(prev.x, next.x, raw), y: lerp(prev.y, next.y, raw) };
}

export interface CursorState {
  x: number;
  y: number;
  visible: boolean;
  click: number;
  bounce: number;
  rotation: number;
}

export function cursorAt(
  samples: CursorSample[],
  tMs: number,
  config: CursorOverlayConfig,
): CursorState | null {
  if (!config.enabled || samples.length === 0) return null;
  const sorted = [...samples].sort((a, b) => a.tMs - b.tMs);
  if (tMs < sorted[0].tMs) return null;
  const idleLimit = config.hideWhenIdleMs ?? Number.POSITIVE_INFINITY;
  if (tMs > sorted[sorted.length - 1].tMs + idleLimit) return null;

  let index = sorted.findIndex((sample) => sample.tMs > tMs);
  if (index === -1) index = sorted.length;
  const prev = index === 0 ? sorted[0] : sorted[index - 1];
  const next = index >= sorted.length ? sorted[sorted.length - 1] : sorted[index];
  const span = next.tMs - prev.tMs;
  const raw = span === 0 ? 1 : (tMs - prev.tMs) / span;
  const smooth = lerp(raw, ease(raw), Math.min(1, Math.max(0, config.smoothing)));
  const x = lerp(prev.x, next.x, smooth);
  const y = lerp(prev.y, next.y, smooth);

  let lastMove = 0;
  for (const sample of sorted) {
    if (sample.tMs <= tMs && sample.buttons === 0) lastMove = sample.tMs;
  }
  const visible = tMs - lastMove <= idleLimit;

  let click = 0;
  let bounce = 0;
  for (const sample of sorted) {
    if (sample.tMs <= tMs && sample.buttons !== 0) {
      const age = tMs - sample.tMs;
      const effectDuration = Math.max(1, config.clickEffectDurationMs);
      const bounceDuration = Math.max(1, config.clickBounceDurationMs);
      click = age < effectDuration ? 1 - age / effectDuration : 0;
      bounce = age < bounceDuration ? 1 - age / bounceDuration : 0;
    }
  }

  const dt = span / 1000;
  const dx = next.x - prev.x;
  const dy = next.y - prev.y;
  const distance = Math.hypot(dx, dy);
  const rotation =
    config.sway > 0 && distance > 0.0001 && dt > 0
      ? Math.max(-1, Math.min(1, (dx + dy * 0.65) / distance)) *
        Math.min(1, distance / dt / 2) *
        (Math.PI / 18) *
        config.sway
      : 0;

  return { x, y, visible, click, bounce, rotation };
}

export function timeToX(ms: number, durationMs: number, width: number): number {
  if (durationMs <= 0) return 0;
  return Math.max(0, Math.min(width, (ms / durationMs) * width));
}
