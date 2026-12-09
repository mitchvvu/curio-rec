import { convertFileSrc, invoke } from "@tauri-apps/api/core";

export type SourceKind = "monitor" | "window";

export interface CaptureSource {
  id: string;
  kind: SourceKind;
  title: string;
  appName?: string | null;
  x: number;
  y: number;
  width: number;
  height: number;
  isPrimary: boolean;
  thumbnail?: string | null;
}

export interface CursorSample {
  tMs: number;
  x: number;
  y: number;
  buttons: number;
}

export interface AutoZoomConfig {
  enabled: boolean;
  targetZoom: number;
  padding: number;
  minHoldMs: number;
  maxSegmentMs: number;
  idleSplitMs: number;
  rampMs: number;
  clickWeight: number;
  followCursor: boolean;
  followMargin: number;
  followSmoothing: number;
}

export type CursorStyle = "macos" | "windows11" | "boldOutline" | "dot";
export type CursorClickEffect = "none" | "ring" | "ripple" | "burst";

export interface CursorOverlayConfig {
  enabled: boolean;
  sizePx: number;
  highlight: boolean;
  hideWhenIdleMs: number | null;
  smoothing: number;
  style: CursorStyle;
  clickEffect: CursorClickEffect;
  clickEffectColor: [number, number, number];
  clickEffectScale: number;
  clickEffectOpacity: number;
  clickEffectDurationMs: number;
  clickBounce: number;
  clickBounceDurationMs: number;
  sway: number;
}

export type CameraCorner = "topLeft" | "topRight" | "bottomLeft" | "bottomRight";
export type CameraShape = "circle" | "rounded";

export interface CameraOverlayConfig {
  enabled: boolean;
  corner: CameraCorner;
  size: number;
  margin: number;
  mirror: boolean;
  shape: CameraShape;
  radius: number;
}

export type BackgroundMode = "blur" | "color";

export interface BackgroundConfig {
  enabled: boolean;
  inset: number;
  mode: BackgroundMode;
  color: [number, number, number];
  radius: number;
}

export interface CameraCapture {
  device: string;
  width: number;
  height: number;
  fps: number;
  frameCount: number;
  offsetMs: number;
}

export interface MicrophoneCapture {
  device: string;
  file: string;
  sampleRate: number;
  channels: number;
  offsetMs: number;
  durationMs: number;
}

export interface CapturedFrame {
  index: number;
  tMs: number;
  file: string;
}

export interface ClipTrim {
  startMs: number;
  endMs: number;
}

export interface SubtitleCue {
  id: number;
  startMs: number;
  endMs: number;
  text: string;
}

export interface RecordingMeta {
  id: string;
  title: string;
  source: CaptureSource;
  width: number;
  height: number;
  fps: number;
  startedAt: string;
  durationMs: number;
  /** Time from the session start to the first screen frame; aligns the side tracks. */
  videoOffsetMs?: number;
  /** Native recordings keep a single screen video file and no frames. */
  video?: string | null;
  frames: CapturedFrame[];
  cursor: CursorSample[];
  autoZoom: AutoZoomConfig;
  cursorOverlay: CursorOverlayConfig;
  camera?: CameraCapture | null;
  microphone?: MicrophoneCapture | null;
  /** System-audio (desktop loopback) track captured beside the screen. */
  systemAudio?: MicrophoneCapture | null;
  cameraOverlay?: CameraOverlayConfig;
  background?: BackgroundConfig;
  subtitles?: SubtitleCue[];
  trim?: ClipTrim | null;
  zoomSegments?: ZoomSegment[] | null;
  projectPath?: string | null;
}

export interface RecordingSummary {
  id: string;
  title: string;
  width: number;
  height: number;
  fps: number;
  durationMs: number;
  frameCount: number;
  startedAt: string;
  projectPath?: string | null;
  previewFile?: string | null;
  previewPath?: string | null;
}

export interface ZoomSegment {
  startMs: number;
  endMs: number;
  centerX: number;
  centerY: number;
  zoom: number;
}

export interface RecordingDetail {
  meta: RecordingMeta;
  dir: string;
  projectPath?: string | null;
  previewFrame?: string | null;
  zoomSegments: ZoomSegment[];
}

export interface RecorderStatus {
  recording: boolean;
  elapsedMs: number;
  frameCount: number;
  cursorSamples: number;
  previewPath?: string | null;
  error?: string | null;
}

export interface AppInfo {
  name: string;
  version: string;
  recordingsDir: string;
  engine: string;
  debug: boolean;
}

export interface CaptureCapabilities {
  /** System-audio (desktop loopback) capture is available on this platform. */
  systemAudio: boolean;
}

export type ExportFormat = "fcproj" | "otio" | "srt" | "mp4" | "gif" | "mov" | "xml";

export interface ExportStatus {
  active: boolean;
  progress: number;
  message: string;
  outputPath?: string | null;
  error?: string | null;
  /** Exporter notes, such as interchange warnings. */
  notes?: string[];
}

export const isDesktop = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

export const DEFAULT_AUTO_ZOOM: AutoZoomConfig = {
  enabled: true,
  targetZoom: 1.6,
  padding: 0.16,
  minHoldMs: 500,
  maxSegmentMs: 8000,
  idleSplitMs: 2500,
  rampMs: 420,
  clickWeight: 6,
  followCursor: true,
  followMargin: 0.25,
  followSmoothing: 0.5,
};

export const DEFAULT_CURSOR_OVERLAY: CursorOverlayConfig = {
  enabled: true,
  sizePx: 28,
  highlight: true,
  hideWhenIdleMs: 2500,
  smoothing: 0.35,
  style: "macos",
  clickEffect: "ring",
  clickEffectColor: [255, 106, 74],
  clickEffectScale: 1,
  clickEffectOpacity: 1,
  clickEffectDurationMs: 600,
  clickBounce: 0.25,
  clickBounceDurationMs: 230,
  sway: 0.3,
};

export const DEFAULT_CAMERA_OVERLAY: CameraOverlayConfig = {
  enabled: true,
  corner: "bottomRight",
  size: 0.16,
  margin: 0.035,
  mirror: true,
  shape: "circle",
  radius: 0.18,
};

export const DEFAULT_BACKGROUND: BackgroundConfig = {
  enabled: false,
  inset: 0.9,
  mode: "blur",
  color: [24, 24, 24],
  radius: 0.012,
};

export function joinPath(base: string, ...parts: string[]): string {
  const sep = base.includes("\\") ? "\\" : "/";
  const head = base.replace(/[\\/]+$/, "");
  const tail = parts.map((part) => part.replace(/^[\\/]+/, ""));
  return [head, ...tail].join(sep);
}

export function assetUrl(path?: string | null): string {
  if (!path || !isDesktop) return "";
  try {
    return convertFileSrc(path);
  } catch {
    return "";
  }
}

export function frameUrl(detail: RecordingDetail, file: string): string {
  return assetUrl(joinPath(detail.dir, "frames", file));
}

export async function getAppInfo(): Promise<AppInfo> {
  if (!isDesktop) {
    return {
      name: "Curio Rec",
      version: "0.1.0",
      recordingsDir: "C:\\Users\\you\\AppData\\Roaming\\ai.curiorec.app\\recordings",
      engine: "FilmCraft 0.21.0 (upstream mirror)",
      debug: false,
    };
  }
  return invoke<AppInfo>("app_info");
}

export async function listSources(includeWindows = true, withThumbnails = true): Promise<CaptureSource[]> {
  if (!isDesktop) return demoSources();
  return invoke<CaptureSource[]>("list_capture_sources", { includeWindows, withThumbnails });
}

export async function listCameras(): Promise<string[]> {
  if (!isDesktop) return ["Demo Camera"];
  return invoke<string[]>("list_cameras");
}

export async function getCaptureCapabilities(): Promise<CaptureCapabilities> {
  if (!isDesktop) return { systemAudio: true };
  return invoke<CaptureCapabilities>("capture_capabilities");
}

export async function listMicrophones(): Promise<string[]> {
  if (!isDesktop) return ["Demo Microphone"];
  return invoke<string[]>("list_microphones");
}

export async function startRecording(options: {
  sourceId: string;
  fps: number;
  captureCursor: boolean;
  autoZoom: AutoZoomConfig;
  cursorOverlay: CursorOverlayConfig;
  camera?: string | null;
  microphone?: string | null;
  systemAudio?: boolean;
}): Promise<RecorderStatus> {
  if (!isDesktop) {
    demoStartedAt = Date.now();
    return demoStatus();
  }
  return invoke<RecorderStatus>("start_recording", {
    sourceId: options.sourceId,
    fps: options.fps,
    captureCursor: options.captureCursor,
    autoZoom: options.autoZoom,
    cursorOverlay: options.cursorOverlay,
    camera: options.camera ?? null,
    microphone: options.microphone ?? null,
  });
}

export async function recordingStatus(): Promise<RecorderStatus> {
  if (!isDesktop) return demoStatus();
  return invoke<RecorderStatus>("recording_status");
}

export async function startNativeRecording(options: {
  sourceId: string;
  fps: number;
  captureCursor: boolean;
  autoZoom: AutoZoomConfig;
  cursorOverlay: CursorOverlayConfig;
  camera?: string | null;
  microphone?: string | null;
  systemAudio?: boolean;
}): Promise<RecorderStatus> {
  if (!isDesktop) {
    demoStartedAt = Date.now();
    return demoStatus();
  }
  return invoke<RecorderStatus>("start_native_recording", {
    sourceId: options.sourceId,
    fps: options.fps,
    captureCursor: options.captureCursor,
    autoZoom: options.autoZoom,
    cursorOverlay: options.cursorOverlay,
    camera: options.camera ?? null,
    microphone: options.microphone ?? null,
    systemAudio: options.systemAudio ?? false,
  });
}

export async function stopNativeRecording(): Promise<RecordingDetail> {
  if (!isDesktop) return stopRecording();
  return invoke<RecordingDetail>("stop_native_recording");
}

export async function stopRecording(): Promise<RecordingDetail> {
  if (!isDesktop) {
    const duration = demoStartedAt ? Date.now() - demoStartedAt : 0;
    demoStartedAt = null;
    return { ...demoDetail, meta: { ...demoDetail.meta, durationMs: Math.max(4200, duration) } };
  }
  return invoke<RecordingDetail>("stop_recording");
}

export async function listRecordings(): Promise<RecordingSummary[]> {
  if (!isDesktop) return demoSummaries();
  return invoke<RecordingSummary[]>("list_recordings");
}

export async function getRecording(id: string): Promise<RecordingDetail> {
  if (!isDesktop) return { ...demoDetail, meta: { ...demoDetail.meta, id } };
  return invoke<RecordingDetail>("get_recording", { id });
}

export async function updateRecordingEffects(
  id: string,
  autoZoom: AutoZoomConfig,
  cursorOverlay: CursorOverlayConfig,
  replanZoom = false,
  background?: BackgroundConfig | null,
  cameraOverlay?: CameraOverlayConfig | null,
): Promise<RecordingDetail> {
  if (!isDesktop) {
    demoDetail.meta = {
      ...demoDetail.meta,
      id,
      autoZoom,
      cursorOverlay,
      background: background ?? demoDetail.meta.background,
      cameraOverlay: cameraOverlay ?? demoDetail.meta.cameraOverlay,
      zoomSegments: replanZoom ? null : demoDetail.meta.zoomSegments,
    };
    return { ...demoDetail, meta: demoDetail.meta };
  }
  return invoke<RecordingDetail>("update_recording_effects", {
    id,
    autoZoom,
    cursorOverlay,
    replanZoom,
    background: background ?? null,
    cameraOverlay: cameraOverlay ?? null,
  });
}

export async function updateRecordingTrim(id: string, trim: ClipTrim | null): Promise<RecordingDetail> {
  if (!isDesktop) {
    return { ...demoDetail, meta: { ...demoDetail.meta, id, trim } };
  }
  return invoke<RecordingDetail>("update_recording_trim", { id, trim });
}

export async function updateRecordingZoomSegments(id: string, segments: ZoomSegment[]): Promise<RecordingDetail> {
  if (!isDesktop) {
    return { ...demoDetail, meta: { ...demoDetail.meta, id, zoomSegments: segments }, zoomSegments: segments };
  }
  return invoke<RecordingDetail>("update_recording_zoom_segments", { id, segments });
}

export async function updateRecordingSubtitles(id: string, subtitles: SubtitleCue[]): Promise<RecordingDetail> {
  if (!isDesktop) {
    demoDetail.meta = { ...demoDetail.meta, id, subtitles };
    return { ...demoDetail, meta: demoDetail.meta };
  }
  return invoke<RecordingDetail>("update_recording_subtitles", { id, subtitles });
}

export async function importRecordingSubtitles(id: string, content: string): Promise<RecordingDetail> {
  if (!isDesktop) return demoDetail;
  return invoke<RecordingDetail>("import_recording_subtitles", { id, content });
}

export async function exportRecordingSrt(id: string): Promise<string> {
  if (!isDesktop) return `${demoDetail.dir}\\exports\\CurioRec-demo-1.srt`;
  return invoke<string>("export_recording_srt", { id });
}

export async function startExport(
  id: string,
  format: ExportFormat,
  includeEffects: boolean,
  burnSubtitles = false,
): Promise<void> {
  if (!isDesktop) {
    startDemoExport(format);
    return;
  }
  await invoke("start_export", { id, format, includeEffects, burnSubtitles });
}

export async function exportStatus(): Promise<ExportStatus> {
  if (!isDesktop) return demoExportStatus();
  return invoke<ExportStatus>("export_status");
}

export async function deleteRecording(id: string): Promise<void> {
  if (!isDesktop) return;
  await invoke("delete_recording", { id });
}

export async function revealInFolder(path?: string | null): Promise<void> {
  if (!isDesktop || !path) return;
  await invoke("reveal_in_folder", { path });
}

/* ---------- browser preview data (never used inside Tauri) ---------- */

let demoStartedAt: number | null = null;
let demoExportTimer: number | null = null;
let demoExport: ExportStatus = { active: false, progress: 0, message: "" };

function startDemoExport(format: ExportFormat) {
  if (demoExportTimer !== null) window.clearInterval(demoExportTimer);
  demoExport = { active: true, progress: 0, message: "Exporting…", outputPath: null, error: null };
  demoExportTimer = window.setInterval(() => {
    demoExport = { ...demoExport, progress: Math.min(100, demoExport.progress + 12) };
    if (demoExport.progress >= 100) {
      if (demoExportTimer !== null) window.clearInterval(demoExportTimer);
      demoExportTimer = null;
      demoExport = {
        active: false,
        progress: 100,
        message: "Export finished",
        outputPath: `C:\\Users\\you\\AppData\\Roaming\\ai.curiorec.app\\recordings\\demo-1\\exports\\CurioRec-demo-1.${format}`,
        error: null,
      };
    }
  }, 350);
}

function demoExportStatus(): ExportStatus {
  return demoExport;
}

function demoStatus(): RecorderStatus {
  const elapsed = demoStartedAt ? Date.now() - demoStartedAt : 0;
  return {
    recording: demoStartedAt !== null,
    elapsedMs: elapsed,
    frameCount: Math.floor(elapsed / 33),
    cursorSamples: Math.floor(elapsed / 16),
    previewPath: null,
    error: null,
  };
}

function demoThumbnail(): string {
  const svg = `<svg xmlns="http://www.w3.org/2000/svg" width="360" height="203" viewBox="0 0 360 203">
  <defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="#1c2536"/><stop offset="1" stop-color="#0e1117"/></linearGradient></defs>
  <rect width="360" height="203" fill="url(#g)"/>
  <rect x="18" y="16" width="324" height="12" rx="6" fill="#2a3345"/>
  <rect x="18" y="44" width="150" height="120" rx="10" fill="#243147"/>
  <rect x="182" y="44" width="160" height="16" rx="8" fill="#33425c"/>
  <rect x="182" y="70" width="120" height="10" rx="5" fill="#2b394f"/>
  <rect x="182" y="90" width="150" height="10" rx="5" fill="#2b394f"/>
  <rect x="182" y="124" width="76" height="24" rx="12" fill="#ff6b4a"/>
</svg>`;
  return `data:image/svg+xml;charset=utf-8,${encodeURIComponent(svg)}`;
}

function demoSources(): CaptureSource[] {
  return [
    {
      id: "monitor:1",
      kind: "monitor",
      title: "Display 1 · 2560 × 1440",
      x: 0,
      y: 0,
      width: 2560,
      height: 1440,
      isPrimary: true,
      thumbnail: demoThumbnail(),
    },
    {
      id: "monitor:2",
      kind: "monitor",
      title: "Display 2 · 1920 × 1080",
      x: 2560,
      y: 0,
      width: 1920,
      height: 1080,
      isPrimary: false,
      thumbnail: demoThumbnail(),
    },
    {
      id: "window:12",
      kind: "window",
      title: "CurioRec — Product demo",
      appName: "Arc",
      x: 120,
      y: 80,
      width: 1440,
      height: 900,
      isPrimary: false,
      thumbnail: null,
    },
    {
      id: "window:18",
      kind: "window",
      title: "Figma — Landing page exploration",
      appName: "Figma",
      x: 200,
      y: 120,
      width: 1280,
      height: 800,
      isPrimary: false,
      thumbnail: null,
    },
  ];
}

const demoMeta: RecordingMeta = {
  id: "demo-1",
  title: "Product walkthrough",
  source: demoSources()[0],
  width: 2560,
  height: 1440,
  fps: 30,
  startedAt: "2026-12-06T09:42:00Z",
  durationMs: 38_500,
  videoOffsetMs: 0,
  frames: [],
  cursor: [
    { tMs: 0, x: 0.32, y: 0.4, buttons: 0 },
    { tMs: 900, x: 0.4, y: 0.44, buttons: 0 },
    { tMs: 1_800, x: 0.52, y: 0.48, buttons: 1 },
    { tMs: 2_400, x: 0.54, y: 0.5, buttons: 0 },
    { tMs: 8_000, x: 0.66, y: 0.3, buttons: 0 },
    { tMs: 12_000, x: 0.62, y: 0.34, buttons: 1 },
    { tMs: 18_000, x: 0.22, y: 0.68, buttons: 0 },
    { tMs: 24_000, x: 0.3, y: 0.62, buttons: 0 },
    { tMs: 30_000, x: 0.72, y: 0.54, buttons: 0 },
  ],
  autoZoom: DEFAULT_AUTO_ZOOM,
  cursorOverlay: DEFAULT_CURSOR_OVERLAY,
  camera: {
    device: "Demo Camera",
    width: 360,
    height: 360,
    fps: 15,
    frameCount: 1,
    offsetMs: 0,
  },
  microphone: null,
  systemAudio: null,
  cameraOverlay: DEFAULT_CAMERA_OVERLAY,
  background: DEFAULT_BACKGROUND,
  subtitles: [
    { id: 1, startMs: 1_200, endMs: 4_200, text: "Start by picking the screen or window you want to record." },
    { id: 2, startMs: 5_400, endMs: 8_600, text: "Clicks become zoom windows automatically." },
    { id: 3, startMs: 17_400, endMs: 21_800, text: "Trim the clip, then export with or without subtitles." },
  ],
  trim: null,
  zoomSegments: null,
  projectPath: "C:\\Users\\you\\AppData\\Roaming\\ai.curiorec.app\\recordings\\demo-1\\CurioRec-demo-1.fcproj",
};

export const demoDetail: RecordingDetail = {
  meta: demoMeta,
  dir: "C:\\Users\\you\\AppData\\Roaming\\ai.curiorec.app\\recordings\\demo-1",
  projectPath: demoMeta.projectPath,
  previewFrame: null,
  zoomSegments: [
    { startMs: 1_400, endMs: 5_200, centerX: 0.52, centerY: 0.47, zoom: 1.6 },
    { startMs: 7_600, endMs: 12_800, centerX: 0.64, centerY: 0.32, zoom: 1.8 },
    { startMs: 17_200, endMs: 22_400, centerX: 0.26, centerY: 0.64, zoom: 1.65 },
    { startMs: 27_000, endMs: 33_500, centerX: 0.7, centerY: 0.52, zoom: 1.5 },
  ],
};

function demoSummaries(): RecordingSummary[] {
  return [
    {
      id: "demo-1",
      title: "Product walkthrough",
      width: 2560,
      height: 1440,
      fps: 30,
      durationMs: 38_500,
      frameCount: 1155,
      startedAt: "2026-12-06T09:42:00Z",
      projectPath: demoDetail.projectPath,
      previewFile: null,
    },
    {
      id: "demo-2",
      title: "Design review — motion pass",
      width: 1920,
      height: 1080,
      fps: 60,
      durationMs: 92_000,
      frameCount: 5520,
      startedAt: "2026-12-05T16:20:00Z",
      projectPath: "C:\\Users\\you\\AppData\\Roaming\\ai.curiorec.app\\recordings\\demo-2\\CurioRec-demo-2.fcproj",
      previewFile: null,
    },
    {
      id: "demo-3",
      title: "Bug repro: timeline scrub",
      width: 2560,
      height: 1440,
      fps: 30,
      durationMs: 12_600,
      frameCount: 378,
      startedAt: "2026-12-04T11:03:00Z",
      projectPath: "C:\\Users\\you\\AppData\\Roaming\\ai.curiorec.app\\recordings\\demo-3\\CurioRec-demo-3.fcproj",
      previewFile: null,
    },
  ];
}
