import { invoke } from "@tauri-apps/api/core";
import type {
  AutoZoomConfig,
  CaptureSource,
  CursorOverlayConfig,
  RecorderStatus,
  RecordingDetail,
} from "./api";

/** Chrome/Edge prefer H.264 inside WebM because it is much cheaper than VP9 for screen content. */
const SCREEN_MIME_TYPES = [
  "video/webm;codecs=h264",
  "video/webm;codecs=vp9",
  "video/webm;codecs=vp8",
  "video/webm",
] as const;

type DisplayMediaConstraints = MediaTrackConstraints & {
  cursor?: "always" | "motion" | "never";
};

export interface WebRecordingStart {
  id: string;
  dir: string;
  status: RecorderStatus;
}

export interface WebRecordingOptions {
  source: CaptureSource;
  fps: number;
  captureCursor: boolean;
  autoZoom: AutoZoomConfig;
  cursorOverlay: CursorOverlayConfig;
  camera?: string | null;
  microphone?: string | null;
}

export interface WebRecordingSession {
  id: string;
  dir: string;
  stream: MediaStream;
  startStatus: RecorderStatus;
  finish: () => Promise<RecordingDetail>;
  abort: () => Promise<void>;
  /** Fires when the user stops sharing from the system picker UI. */
  onEnded: (callback: () => void) => () => void;
}

export function pickScreenMimeType(): string | undefined {
  if (typeof MediaRecorder === "undefined") return undefined;
  return SCREEN_MIME_TYPES.find((type) => MediaRecorder.isTypeSupported(type));
}

/** Ask WebView2 for a screen stream. The call must happen inside a user gesture. */
export async function acquireDisplayStream(fps: number): Promise<MediaStream> {
  if (typeof navigator === "undefined" || !navigator.mediaDevices?.getDisplayMedia) {
    throw new Error("This WebView does not expose getDisplayMedia, so screen capture is unavailable.");
  }
  const video: DisplayMediaConstraints = {
    frameRate: { ideal: fps, max: fps },
    width: { ideal: 3840, max: 3840 },
    height: { ideal: 2160, max: 2160 },
    // The Rust cursor sampler draws our own cursor; do not burn the OS cursor into the video.
    cursor: "never",
  };
  return navigator.mediaDevices.getDisplayMedia({
    video: video as MediaTrackConstraints,
    audio: false,
  });
}

export async function startWebRecording(
  stream: MediaStream,
  options: WebRecordingOptions,
): Promise<WebRecordingSession> {
  const track = stream.getVideoTracks()[0];
  if (!track) {
    stream.getTracks().forEach((item) => item.stop());
    throw new Error("The selected screen did not provide a video track.");
  }
  const settings = track.getSettings();
  const width = settings.width || options.source.width;
  const height = settings.height || options.source.height;

  let start: WebRecordingStart;
  const nativeStartedAt = performance.now();
  try {
    start = await invoke<WebRecordingStart>("start_web_recording", {
      source: options.source,
      width,
      height,
      fps: options.fps,
      captureCursor: options.captureCursor,
      autoZoom: options.autoZoom,
      cursorOverlay: options.cursorOverlay,
      camera: options.camera ?? null,
      microphone: options.microphone ?? null,
    });
  } catch (error) {
    stream.getTracks().forEach((item) => item.stop());
    throw error;
  }

  const mimeType = pickScreenMimeType();
  const recorderOptions: MediaRecorderOptions = {
    videoBitsPerSecond: bitrateFor(width, height, options.fps),
  };
  if (mimeType) recorderOptions.mimeType = mimeType;

  let recorder: MediaRecorder;
  try {
    recorder = new MediaRecorder(stream, recorderOptions);
  } catch (error) {
    stream.getTracks().forEach((item) => item.stop());
    await invoke("abort_web_recording", { id: start.id }).catch(() => undefined);
    throw error;
  }

  let queue: Promise<void> = Promise.resolve();
  let writeError: Error | null = null;
  const stopped = new Promise<void>((resolve) => {
    recorder.addEventListener("stop", () => resolve(), { once: true });
  });

  recorder.ondataavailable = (event) => {
    if (!event.data.size || writeError) return;
    const blob = event.data;
    queue = queue
      .then(async () => {
        const chunk = await blobToBase64(blob);
        await invoke("append_web_recording_chunk", { id: start.id, chunk });
      })
      .catch((error) => {
        writeError = error instanceof Error ? error : new Error(String(error));
      });
  };
  recorder.onerror = () => {
    writeError = new Error("MediaRecorder failed while recording the screen.");
  };

  try {
    // The Rust workers start before MediaRecorder does; shift the cursor/camera clocks so
    // clicks line up with the video instead of leading it by the device startup time.
    const offsetMs = Math.round(performance.now() - nativeStartedAt);
    await invoke("set_web_recording_video_offset", { id: start.id, offsetMs }).catch(
      () => undefined,
    );
    recorder.start(2_000);
  } catch (error) {
    stream.getTracks().forEach((item) => item.stop());
    await invoke("abort_web_recording", { id: start.id }).catch(() => undefined);
    throw error;
  }

  async function finish(): Promise<RecordingDetail> {
    if (recorder.state !== "inactive") recorder.stop();
    await stopped;
    await queue;
    stream.getTracks().forEach((item) => item.stop());
    if (writeError) {
      await invoke("abort_web_recording", { id: start.id }).catch(() => undefined);
      throw writeError;
    }
    return invoke<RecordingDetail>("stop_web_recording", { id: start.id });
  }

  async function abort(): Promise<void> {
    try {
      if (recorder.state !== "inactive") recorder.stop();
    } catch {
      // The recorder may already be inactive after the track ended.
    }
    stream.getTracks().forEach((item) => item.stop());
    await queue.catch(() => undefined);
    await invoke("abort_web_recording", { id: start.id }).catch(() => undefined);
  }

  function onEnded(callback: () => void): () => void {
    const handler = () => callback();
    track.addEventListener("ended", handler, { once: true });
    return () => track.removeEventListener("ended", handler);
  }

  return {
    id: start.id,
    dir: start.dir,
    stream,
    startStatus: start.status,
    finish,
    abort,
    onEnded,
  };
}

function bitrateFor(width: number, height: number, fps: number): number {
  const pixels = width * height;
  const base =
    pixels >= 3840 * 2160
      ? 24_000_000
      : pixels >= 2560 * 1440
        ? 16_000_000
        : pixels >= 1920 * 1080
          ? 10_000_000
          : 6_000_000;
  const rate = Math.max(1, fps) / 30;
  return Math.round(base * Math.min(2, rate));
}

function blobToBase64(blob: Blob): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = String(reader.result ?? "");
      const comma = result.indexOf(",");
      resolve(comma >= 0 ? result.slice(comma + 1) : result);
    };
    reader.onerror = () => reject(reader.error ?? new Error("Could not read the recording chunk."));
    reader.readAsDataURL(blob);
  });
}
