import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from "react";
import {
  assetUrl,
  frameUrl,
  isDesktop,
  joinPath,
  DEFAULT_BACKGROUND,
  DEFAULT_CAMERA_OVERLAY,
  DEFAULT_CURSOR_OVERLAY,
  type RecordingDetail,
  type SubtitleCue,
} from "../../lib/api";
import { cameraAtWithFollow, cursorAt, formatTimer } from "../../lib/format";
import { useI18n } from "../../i18n";
import { Icon } from "../../components/Icons";
import { CursorGlyph } from "../../components/CursorGlyph";

export function PreviewStage({
  detail,
  timeMs,
  playing,
  subtitles,
  onTogglePlay,
  onVideoTime,
}: {
  detail: RecordingDetail;
  timeMs: number;
  playing: boolean;
  subtitles?: SubtitleCue[];
  onTogglePlay: () => void;
  /** Reported while a native recording plays, so the timeline follows the movie. */
  onVideoTime?: (ms: number) => void;
}) {
  const { t } = useI18n();
  const { meta } = detail;
  const holder = useRef<HTMLDivElement>(null);
  const videoRef = useRef<HTMLVideoElement>(null);
  const seekClock = useRef(0);
  const [box, setBox] = useState({ width: 0, height: 0, left: 0, top: 0 });

  useLayoutEffect(() => {
    const element = holder.current;
    if (!element) return;
    const measure = () => {
      const rect = element.getBoundingClientRect();
      const ratio = meta.width / Math.max(1, meta.height);
      let width = rect.width;
      let height = width / ratio;
      if (height > rect.height) {
        height = rect.height;
        width = height * ratio;
      }
      setBox({ width, height, left: (rect.width - width) / 2, top: (rect.height - height) / 2 });
    };
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [meta.width, meta.height]);

  const cursorConfig = meta.cursorOverlay ?? DEFAULT_CURSOR_OVERLAY;
  const cursorStyle = cursorConfig.style ?? "macos";
  const camera = cameraAtWithFollow(
    detail.zoomSegments,
    meta.cursor,
    timeMs,
    meta.autoZoom.rampMs,
    meta.autoZoom.followMargin ?? 0.25,
    meta.autoZoom.followSmoothing ?? 0.5,
    meta.autoZoom.followCursor,
  );
  const cursor = cursorAt(meta.cursor, timeMs, cursorConfig);
  const cue = (subtitles ?? meta.subtitles ?? []).find(
    (candidate) => timeMs >= candidate.startMs && timeMs < candidate.endMs,
  );
  const frame = [...meta.frames].reverse().find((candidate) => candidate.tMs <= timeMs) ?? meta.frames[0];
  const source = frame ? frameUrl(detail, frame.file) : assetUrl(detail.previewFrame);
  // Native recordings store one movie instead of a frame sequence.
  const videoSrc = meta.video ? assetUrl(joinPath(detail.dir, meta.video)) : "";

  useEffect(() => {
    const video = videoRef.current;
    if (!video) return;
    if (playing) {
      void video.play().catch(() => undefined);
    } else {
      video.pause();
      // Pausing snaps to the UI clock once; playback itself is never seeked.
      const target = Math.max(0, timeMs / 1000);
      if (Math.abs(video.currentTime - target) > 0.08) {
        try {
          video.currentTime = target;
        } catch {
          // Metadata is not ready yet; onLoadedMetadata applies the seek.
        }
      }
    }
    seekClock.current = timeMs;
  }, [playing, videoSrc]);

  useEffect(() => {
    const video = videoRef.current;
    if (!video || !videoSrc) return;
    // The editor clock ticks every animation frame; seeking on each tick would
    // restart the decoder and turn playback into a slideshow. Only react to
    // real jumps (timeline scrubbing) and to scrubbing while paused.
    const jumped = Math.abs(timeMs - seekClock.current) > 600;
    seekClock.current = timeMs;
    if (playing && !jumped) return;
    const target = Math.max(0, timeMs / 1000);
    if (Math.abs(video.currentTime - target) > 0.08) {
      try {
        video.currentTime = target;
      } catch {
        // Ignore until metadata arrives.
      }
    }
  }, [timeMs, videoSrc, playing]);

  useEffect(() => {
    if (!playing || !videoSrc || !onVideoTime) return;
    const video = videoRef.current;
    if (!video) return;
    let cancelled = false;
    let raf = 0;
    const report = () => {
      if (!cancelled) onVideoTime(video.currentTime * 1000);
    };
    if (typeof video.requestVideoFrameCallback === "function") {
      const loop = () => {
        if (cancelled) return;
        report();
        video.requestVideoFrameCallback(loop);
      };
      loop();
    } else {
      const loop = () => {
        if (cancelled) return;
        report();
        raf = requestAnimationFrame(loop);
      };
      loop();
    }
    return () => {
      cancelled = true;
      cancelAnimationFrame(raf);
    };
  }, [playing, videoSrc, onVideoTime]);
  const transform = `translate(${-camera.zoom * (camera.centerX - 0.5) * 100}%, ${-camera.zoom * (camera.centerY - 0.5) * 100}%) scale(${camera.zoom})`;

  const background = meta.background ?? DEFAULT_BACKGROUND;
  const backgroundEnabled = background.enabled;
  const inset = backgroundEnabled ? background.inset : 1;
  const cursorSize = ((cursorConfig.sizePx ?? 28) * inset) / camera.zoom;
  const glyphWidth = Math.max(6, cursorSize);
  const glyphHeight = cursorStyle === "dot" ? glyphWidth : glyphWidth * (34 / 26);
  const bounceScale = 1 + (cursorConfig.clickBounce ?? 0) * (cursor?.bounce ?? 0);
  const effectBase = Math.max(14, cursorSize * 2.2);
  const effectColor = `rgb(${(cursorConfig.clickEffectColor ?? [255, 106, 74]).join(", ")})`;
  const effectScale = cursorConfig.clickEffectScale ?? 1;
  const effectOpacity = cursorConfig.clickEffectOpacity ?? 1;
  const effectReveal = cursor ? 1 - cursor.click : 0;
  const cursorRotation = `${cursor?.rotation ?? 0}rad`;
  const glyphAnchor = cursorStyle === "dot" ? "50% 50%" : "8% 6%";
  const glyphOffset =
    cursorStyle === "dot" ? "translate(-50%, -50%)" : "translate(-8%, -6%)";
  const backgroundUrl = backgroundEnabled ? assetUrl(joinPath(detail.dir, "background.jpg")) : "";
  const contentInset = (1 - inset) * 50;

  const backdropStyle: CSSProperties = {};
  if (backgroundEnabled) {
    if (backgroundUrl) {
      backdropStyle.backgroundImage = `url("${backgroundUrl}")`;
    } else if (background.mode === "color") {
      backdropStyle.backgroundColor = `rgb(${background.color.join(", ")})`;
    } else {
      // Browser demo has no generated background file; keep the styled frame visible.
      backdropStyle.background = "linear-gradient(135deg, #2a2a2a, #101010)";
    }
  }
  const contentRadius =
    Math.max(0.001, background.radius) * (box.width || 640) * inset;
  const contentStyle: CSSProperties = backgroundEnabled
    ? {
        top: `${contentInset}%`,
        left: `${contentInset}%`,
        right: `${contentInset}%`,
        bottom: `${contentInset}%`,
        borderRadius: `${contentRadius}px`,
      }
    : { inset: 0 };

  const cameraOverlay = meta.cameraOverlay ?? DEFAULT_CAMERA_OVERLAY;
  const capture = meta.camera ?? null;
  let cameraSource = "";
  if (capture && cameraOverlay.enabled && capture.frameCount > 0) {
    if (!isDesktop) {
      cameraSource = "demo";
    } else {
      const elapsed = timeMs - capture.offsetMs;
      if (elapsed >= 0) {
        const index = Math.min(
          capture.frameCount - 1,
          Math.floor((elapsed / 1000) * capture.fps),
        );
        cameraSource = assetUrl(
          joinPath(detail.dir, "camera", `frame_${String(index + 1).padStart(6, "0")}.jpg`),
        );
      }
    }
  }
  const cameraOffset = `${cameraOverlay.margin * 100}%`;
  const bubbleStyle: CSSProperties = {
    width: `${cameraOverlay.size * 100}%`,
    aspectRatio: "1 / 1",
    borderRadius:
      cameraOverlay.shape === "circle" ? "50%" : `${cameraOverlay.radius * 100}%`,
  };
  if (cameraOverlay.corner === "topLeft" || cameraOverlay.corner === "topRight") {
    bubbleStyle.top = cameraOffset;
  } else {
    bubbleStyle.bottom = cameraOffset;
  }
  if (cameraOverlay.corner === "topLeft" || cameraOverlay.corner === "bottomLeft") {
    bubbleStyle.left = cameraOffset;
  } else {
    bubbleStyle.right = cameraOffset;
  }

  return (
    <div className="preview-panel">
      <div className="preview-toolbar">
        <span className="preview-badge"><span className="live-dot" /> {t("editor.preview")}</span>
        <span className="preview-meta">{meta.width} × {meta.height} · {camera.zoom.toFixed(2)}×</span>
      </div>
      <div className="stage" ref={holder}>
        <div
          className="stage-canvas"
          style={{ width: box.width || "100%", height: box.height || "100%", left: box.left, top: box.top }}
        >
          {backgroundEnabled && (
            <div className="stage-backdrop" style={backdropStyle}>
              {!backgroundUrl && background.mode === "blur" && source && (
                <img
                  className="stage-backdrop-image"
                  src={source}
                  alt=""
                  draggable={false}
                />
              )}
            </div>
          )}
          <div className="stage-content" style={contentStyle}>
          <div className="stage-transform" style={{ transform }}>
            {videoSrc ? (
              <video
                ref={videoRef}
                className="stage-image"
                src={videoSrc}
                muted
                playsInline
                preload="auto"
                onLoadedMetadata={(event) => {
                  event.currentTarget.currentTime = Math.max(0, timeMs / 1000);
                }}
                onEnded={(event) => {
                  onVideoTime?.(event.currentTarget.duration * 1000);
                }}
              />
            ) : source ? (
              <img className="stage-image" src={source} alt={t("editor.preview")} draggable={false} />
            ) : (
              <div className="stage-demo">
                <div className="demo-window">
                  <div className="demo-toolbar"><span /><span /><span /></div>
                  <div className="demo-body">
                    <div className="demo-side">
                      <div className="demo-line w70" />
                      <div className="demo-line w50" />
                      <div className="demo-line w60" />
                      <div className="demo-line w40" />
                    </div>
                    <div className="demo-main">
                      <div className="demo-hero" />
                      <div className="demo-line w80" />
                      <div className="demo-line w55" />
                      <div className="demo-button" />
                    </div>
                  </div>
                </div>
              </div>
            )}
            {cursor?.visible && (
              <>
                {cursorConfig.clickEffect !== "none" && cursor.click > 0.01 && (
                  <div
                    className="cursor-effect-layer"
                    style={{
                      left: `${cursor.x * 100}%`,
                      top: `${cursor.y * 100}%`,
                      width: effectBase,
                      height: effectBase,
                    }}
                  >
                    {cursorConfig.clickEffect === "ring" && (
                      <span
                        className="cursor-ring-effect"
                        style={{
                          width: `${(0.45 + effectReveal * 1.1) * 100}%`,
                          height: `${(0.45 + effectReveal * 1.1) * 100}%`,
                          borderWidth: Math.max(1.5, cursorSize * 0.055),
                          borderColor: effectColor,
                          opacity: cursor.click * effectOpacity,
                        }}
                      />
                    )}
                    {cursorConfig.clickEffect === "ripple" && (
                      <span
                        className="cursor-ripple-effect"
                        style={{
                          width: `${(0.35 + effectReveal * 1.3) * 100}%`,
                          height: `${(0.35 + effectReveal * 1.3) * 100}%`,
                          backgroundColor: effectColor,
                          opacity: cursor.click * effectOpacity * 0.35,
                        }}
                      />
                    )}
                    {cursorConfig.clickEffect === "burst" && (
                      <svg
                        viewBox="-50 -50 100 100"
                        className="cursor-burst-effect"
                        style={{
                          opacity: cursor.click * effectOpacity,
                          transform: `scale(${0.45 + effectReveal * 1.15})`,
                        }}
                      >
                        {Array.from({ length: 10 }, (_, index) => {
                          const angle = -Math.PI / 2 + (index * Math.PI * 2) / 10;
                          const inner = 13;
                          const outer = 45 * effectScale;
                          return (
                            <line
                              key={index}
                              x1={Math.cos(angle) * inner}
                              y1={Math.sin(angle) * inner}
                              x2={Math.cos(angle) * outer}
                              y2={Math.sin(angle) * outer}
                              stroke={effectColor}
                              strokeWidth={3}
                              strokeLinecap="round"
                            />
                          );
                        })}
                      </svg>
                    )}
                  </div>
                )}
                <div
                  className="cursor-glyph-layer"
                  style={{
                    left: `${cursor.x * 100}%`,
                    top: `${cursor.y * 100}%`,
                    width: glyphWidth,
                    height: glyphHeight,
                    transform: glyphOffset,
                  }}
                >
                  <div
                    className="cursor-glyph"
                    style={{
                      transformOrigin: glyphAnchor,
                      transform: `rotate(${cursorRotation}) scale(${bounceScale})`,
                    }}
                  >
                    <CursorGlyph style={cursorStyle} />
                  </div>
                </div>
              </>
            )}
          </div>
          </div>
          {cameraSource && (
            <div className="camera-bubble" style={bubbleStyle}>
              {cameraSource === "demo" ? (
                <div className="camera-demo">
                  <Icon name="record" size={26} />
                </div>
              ) : (
                <img
                  src={cameraSource}
                  alt="Webcam"
                  draggable={false}
                  style={{ transform: cameraOverlay.mirror ? "scaleX(-1)" : undefined }}
                />
              )}
            </div>
          )}
          {cue && (
            <div
              className="subtitle-overlay"
              style={{ fontSize: Math.max(12, Math.round((box.width || 640) * 0.026)) }}
            >
              {cue.text}
            </div>
          )}
        </div>
        <button type="button" className="stage-play" onClick={onTogglePlay} aria-label={playing ? "Pause" : "Play"}>
          <Icon name={playing ? "pause" : "play"} size={20} />
        </button>
        <div className="stage-time">{formatTimer(timeMs)}</div>
      </div>
    </div>
  );
}
