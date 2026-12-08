import { useMemo, useRef } from "react";
import type { ClipTrim, RecordingDetail, ZoomSegment } from "../../lib/api";
import { formatDuration, localizedTitle } from "../../lib/format";
import { useI18n } from "../../i18n";
import { Icon } from "../../components/Icons";

const TRACK_HEIGHT = 34;
const MIN_ZOOM = 200;

type Drag =
  | { kind: "trim-in" | "trim-out"; startX: number; initial: ClipTrim; last: ClipTrim }
  | { kind: "zoom-move" | "zoom-in" | "zoom-out"; index: number; startX: number; initial: ZoomSegment; last: ZoomSegment };

export function Timeline({
  detail,
  timeMs,
  trim,
  segments,
  selectedZoom,
  onSeek,
  onTrimChange,
  onSegmentsChange,
  onSelectZoom,
  onAddZoom,
  onDeleteZoom,
  onResetZoom,
}: {
  detail: RecordingDetail;
  timeMs: number;
  trim: ClipTrim;
  segments: ZoomSegment[];
  selectedZoom: number | null;
  onSeek: (ms: number) => void;
  onTrimChange: (trim: ClipTrim, commit: boolean) => void;
  onSegmentsChange: (segments: ZoomSegment[], commit: boolean) => void;
  onSelectZoom: (index: number | null) => void;
  onAddZoom: () => void;
  onDeleteZoom: () => void;
  onResetZoom: () => void;
}) {
  const { t } = useI18n();
  const { meta } = detail;
  const duration = Math.max(1, meta.durationMs || (meta.frames.at(-1)?.tMs ?? 0));
  const lanes = useRef<HTMLDivElement>(null);
  const drag = useRef<Drag | null>(null);

  const ratioAt = (clientX: number) => {
    const element = lanes.current;
    if (!element) return 0;
    const rect = element.getBoundingClientRect();
    return Math.min(1, Math.max(0, (clientX - rect.left) / rect.width));
  };

  const seek = (clientX: number) => {
    const ratio = ratioAt(clientX);
    onSeek(ratio * duration);
  };

  const ticks = useMemo(() => {
    const target = 9;
    const raw = duration / 1000 / target;
    const step = raw <= 1 ? 1 : raw <= 2 ? 2 : raw <= 5 ? 5 : raw <= 10 ? 10 : 30;
    const out: number[] = [];
    for (let second = 0; second * 1000 <= duration; second += step) out.push(second * 1000);
    return out;
  }, [duration]);

  const cursorDots = useMemo(() => {
    const samples = meta.cursor;
    if (samples.length <= 240) return samples;
    const stride = Math.ceil(samples.length / 240);
    return samples.filter((_, index) => index % stride === 0);
  }, [meta.cursor]);

  const move = (clientX: number) => {
    const current = drag.current;
    if (!current) return;
    const rect = lanes.current?.getBoundingClientRect();
    if (!rect) return;
    const delta = ((clientX - current.startX) / rect.width) * duration;
    if (current.kind === "trim-in" || current.kind === "trim-out") {
      const initial = current.initial;
      const next =
        current.kind === "trim-in"
          ? { startMs: Math.round(Math.min(Math.max(0, initial.startMs + delta), initial.endMs - MIN_ZOOM)), endMs: initial.endMs }
          : { startMs: initial.startMs, endMs: Math.round(Math.max(Math.min(duration, initial.endMs + delta), initial.startMs + MIN_ZOOM)) };
      current.last = next;
      onTrimChange(next, false);
      return;
    }
    if (current.kind !== "zoom-move" && current.kind !== "zoom-in" && current.kind !== "zoom-out") return;
    const initial = current.initial;
    const length = initial.endMs - initial.startMs;
    let next: ZoomSegment;
    if (current.kind === "zoom-move") {
      const start = Math.max(0, Math.min(duration - length, initial.startMs + delta));
      next = { ...initial, startMs: Math.round(start), endMs: Math.round(start + length) };
    } else if (current.kind === "zoom-in") {
      next = { ...initial, startMs: Math.round(Math.max(0, Math.min(initial.endMs - MIN_ZOOM, initial.startMs + delta))) };
    } else {
      next = { ...initial, endMs: Math.round(Math.max(initial.startMs + MIN_ZOOM, Math.min(duration, initial.endMs + delta))) };
    }
    current.last = next;
    const updated = segments.map((segment, index) => (index === current.index ? next : segment));
    onSegmentsChange(updated, false);
  };

  const endDrag = () => {
    const current = drag.current;
    drag.current = null;
    if (!current) return;
    if (current.kind === "trim-in" || current.kind === "trim-out") {
      onTrimChange(current.last, true);
    } else {
      onSegmentsChange(segments, true);
    }
  };

  const progress = Math.min(100, (timeMs / duration) * 100);
  const trimLeft = (trim.startMs / duration) * 100;
  const trimWidth = ((trim.endMs - trim.startMs) / duration) * 100;

  return (
    <div className="timeline-shell">
      <div className="timeline-toolbar">
        <span className="timeline-hint">{t("timeline.hint")}</span>
        <div className="timeline-tools">
          <button type="button" className="mini-button" onClick={onAddZoom}>
            <Icon name="zoom" size={13} /> {t("timeline.addZoom")}
          </button>
          <button type="button" className="mini-button" onClick={onDeleteZoom} disabled={selectedZoom === null}>
            <Icon name="trash" size={13} /> {t("timeline.deleteZoom")}
          </button>
          <button type="button" className="mini-button" onClick={onResetZoom}>
            <Icon name="refresh" size={13} /> {t("timeline.resetZoom")}
          </button>
        </div>
      </div>
      <div className="timeline">
        <div className="timeline-labels">
          <div className="timeline-ruler-spacer" />
          <div className="lane-label" style={{ height: TRACK_HEIGHT }}><Icon name="film" size={14} /> {t("timeline.screen")}</div>
          <div className="lane-label" style={{ height: TRACK_HEIGHT }}><Icon name="zoom" size={14} /> {t("timeline.autoZoom")}</div>
          <div className="lane-label" style={{ height: TRACK_HEIGHT }}><Icon name="cursor" size={14} /> {t("timeline.cursor")}</div>
        </div>
        <div
          className="timeline-lanes"
          ref={lanes}
          onPointerDown={(event) => {
            if (event.target !== event.currentTarget && !(event.target as HTMLElement).classList.contains("lane")) return;
            drag.current = null;
            event.currentTarget.setPointerCapture(event.pointerId);
            seek(event.clientX);
          }}
          onPointerMove={(event) => {
            if (drag.current) move(event.clientX);
            else if (event.buttons === 1) seek(event.clientX);
          }}
          onPointerUp={endDrag}
          onPointerCancel={endDrag}
        >
          <div className="timeline-ruler">
            {ticks.map((tick) => (
              <span key={tick} className="ruler-tick" style={{ left: `${(tick / duration) * 100}%` }}>
                {formatDuration(tick)}
              </span>
            ))}
          </div>

          <div className="lane screen-lane" style={{ height: TRACK_HEIGHT }}>
            <span className="trim-outside" style={{ width: `${trimLeft}%` }} />
            <span className="trim-outside right" style={{ width: `${Math.max(0, 100 - trimLeft - trimWidth)}%` }} />
            <div className="screen-clip" style={{ left: `${trimLeft}%`, width: `${trimWidth}%` }}>
              <span className="screen-clip-stripes" />
              <span className="clip-name">{localizedTitle(meta.title, t("record.titlePrefix"))}</span>
              <span className="clip-detail">{meta.video ? "MP4" : `${meta.frames.length} frames`} · {meta.fps} fps</span>
              <button
                type="button"
                className="trim-handle trim-in"
                title={t("timeline.trimStart")}
                onPointerDown={(event) => {
                  event.stopPropagation();
                  drag.current = { kind: "trim-in", startX: event.clientX, initial: trim, last: trim };
                  event.currentTarget.setPointerCapture(event.pointerId);
                }}
              />
              <button
                type="button"
                className="trim-handle trim-out"
                title={t("timeline.trimEnd")}
                onPointerDown={(event) => {
                  event.stopPropagation();
                  drag.current = { kind: "trim-out", startX: event.clientX, initial: trim, last: trim };
                  event.currentTarget.setPointerCapture(event.pointerId);
                }}
              />
            </div>
          </div>

          <div className="lane zoom-lane" style={{ height: TRACK_HEIGHT }} onPointerDown={() => onSelectZoom(null)}>
            {segments.map((segment, index) => (
              <div
                key={`${index}-${segment.startMs}`}
                className={`zoom-segment ${selectedZoom === index ? "is-selected" : ""}`}
                style={{
                  left: `${(segment.startMs / duration) * 100}%`,
                  width: `${Math.max(0.8, ((segment.endMs - segment.startMs) / duration) * 100)}%`,
                }}
                title={`${segment.zoom.toFixed(2)}× at ${formatDuration(segment.startMs)}`}
                onPointerDown={(event) => {
                  event.stopPropagation();
                  onSelectZoom(index);
                  drag.current = { kind: "zoom-move", index, startX: event.clientX, initial: segment, last: segment };
                  event.currentTarget.setPointerCapture(event.pointerId);
                }}
              >
                <button
                  type="button"
                  className="zoom-handle left"
                  onPointerDown={(event) => {
                    event.stopPropagation();
                    onSelectZoom(index);
                    drag.current = { kind: "zoom-in", index, startX: event.clientX, initial: segment, last: segment };
                    event.currentTarget.setPointerCapture(event.pointerId);
                  }}
                />
                <span>{segment.zoom.toFixed(1)}×</span>
                <button
                  type="button"
                  className="zoom-handle right"
                  onPointerDown={(event) => {
                    event.stopPropagation();
                    onSelectZoom(index);
                    drag.current = { kind: "zoom-out", index, startX: event.clientX, initial: segment, last: segment };
                    event.currentTarget.setPointerCapture(event.pointerId);
                  }}
                />
              </div>
            ))}
            {segments.length === 0 && <span className="lane-empty">{t("timeline.noZoom")}</span>}
          </div>

          <div className="lane cursor-lane" style={{ height: TRACK_HEIGHT }}>
            {cursorDots.map((sample, index) => (
              <span
                key={`${sample.tMs}-${index}`}
                className={`cursor-pip ${sample.buttons ? "is-click" : ""}`}
                style={{ left: `${(sample.tMs / duration) * 100}%` }}
              />
            ))}
            {cursorDots.length === 0 && <span className="lane-empty">{t("timeline.noCursor")}</span>}
          </div>

          <div className="timeline-playhead" style={{ left: `${progress}%` }}>
            <span className="playhead-cap" />
          </div>
        </div>
      </div>
    </div>
  );
}
