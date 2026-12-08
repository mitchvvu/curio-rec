import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  exportRecordingSrt,
  importRecordingSubtitles,
  updateRecordingEffects,
  updateRecordingSubtitles,
  updateRecordingTrim,
  updateRecordingZoomSegments,
  type AutoZoomConfig,
  type BackgroundConfig,
  type CameraOverlayConfig,
  type ClipTrim,
  type CursorOverlayConfig,
  type RecordingDetail,
  type SubtitleCue,
  type ZoomSegment,
} from "../lib/api";
import { cursorAt, formatDuration, formatTimer, localizedTitle } from "../lib/format";
import { useI18n } from "../i18n";
import { Icon } from "../components/Icons";
import { PreviewStage } from "./editor/PreviewStage";
import { Timeline } from "./editor/Timeline";
import { Inspector } from "./editor/Inspector";
import { SubtitlePanel } from "./editor/SubtitlePanel";
import { ExportDialog } from "./editor/ExportDialog";

export function EditorView({
  detail,
  onUpdated,
  onBack,
  onReveal,
}: {
  detail: RecordingDetail;
  onUpdated: (detail: RecordingDetail) => void;
  onBack: () => void;
  onReveal: (path?: string | null) => void;
}) {
  const { t } = useI18n();
  const fullDuration = Math.max(1, detail.meta.durationMs || (detail.meta.frames.at(-1)?.tMs ?? 0));
  const fallbackTrim = useMemo<ClipTrim>(() => ({ startMs: 0, endMs: fullDuration }), [fullDuration]);
  const [trim, setTrim] = useState<ClipTrim>(detail.meta.trim ?? fallbackTrim);
  const [segments, setSegments] = useState<ZoomSegment[]>(detail.zoomSegments);
  const [selectedZoom, setSelectedZoom] = useState<number | null>(null);
  const [timeMs, setTimeMs] = useState(trim.startMs);
  const [playing, setPlaying] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [flash, setFlash] = useState<string | null>(null);
  const [exportOpen, setExportOpen] = useState(false);
  const [subtitles, setSubtitles] = useState<SubtitleCue[]>(detail.meta.subtitles ?? []);
  const [sideTab, setSideTab] = useState<"effects" | "subtitles">("effects");
  const flashTimer = useRef<number | null>(null);

  const trimLength = Math.max(1, trim.endMs - trim.startMs);
  const dirtySubtitles = useMemo(
    () => JSON.stringify(subtitles) !== JSON.stringify(detail.meta.subtitles ?? []),
    [subtitles, detail.meta.subtitles],
  );
  const trimKey = JSON.stringify(detail.meta.trim ?? null);
  const segmentsKey = JSON.stringify(detail.zoomSegments);

  // Opening a different recording rewinds to its trim start and clears the selection.
  useEffect(() => {
    const nextTrim = detail.meta.trim ?? fallbackTrim;
    setTimeMs(nextTrim.startMs);
    setSelectedZoom(null);
    setPlaying(false);
  }, [detail.meta.id]);

  // Re-sync the handles when the backend rebuilds the project, without moving the playhead.
  useEffect(() => {
    setTrim(detail.meta.trim ?? fallbackTrim);
    setSegments(detail.zoomSegments);
  }, [trimKey, segmentsKey, fallbackTrim]);

  useEffect(() => {
    setTimeMs((current) => Math.min(trim.endMs, Math.max(trim.startMs, current)));
  }, [trim.startMs, trim.endMs]);

  // Saving a subtitle returns a new detail object; keep the cues in sync without touching the playhead.
  useEffect(() => {
    setSubtitles(detail.meta.subtitles ?? []);
  }, [detail.meta.subtitles]);

  useEffect(() => {
    if (!playing) return;
    // Native recordings drive the clock from the <video> element itself, so the
    // playhead cannot drift from what is on screen.
    if (detail.meta.video) return;
    let frame = 0;
    let previous = performance.now();
    const tick = (now: number) => {
      const delta = now - previous;
      previous = now;
      setTimeMs((current) => {
        const next = current + delta;
        if (next >= trim.endMs) {
          setPlaying(false);
          return trim.endMs;
        }
        return next;
      });
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [playing, trim.endMs, detail.meta.video]);

  useEffect(() => {
    if (playing && timeMs >= trim.endMs) {
      setPlaying(false);
      setTimeMs(trim.endMs);
    }
  }, [playing, timeMs, trim.endMs]);

  const toggle = useCallback(() => {
    setPlaying((current) => {
      if (!current && timeMs >= trim.endMs - 10) setTimeMs(trim.startMs);
      return !current;
    });
  }, [timeMs, trim]);

  const notify = (message: string) => {
    setFlash(message);
    if (flashTimer.current) window.clearTimeout(flashTimer.current);
    flashTimer.current = window.setTimeout(() => setFlash(null), 2600);
  };

  const applyEffects = async (
    autoZoom: AutoZoomConfig,
    cursorOverlay: CursorOverlayConfig,
    replanZoom = false,
    background?: BackgroundConfig,
    cameraOverlay?: CameraOverlayConfig,
  ) => {
    setSaving(true);
    setError(null);
    try {
      const next = await updateRecordingEffects(
        detail.meta.id,
        autoZoom,
        cursorOverlay,
        replanZoom,
        background ?? null,
        cameraOverlay ?? null,
      );
      onUpdated(next);
      notify(t("editor.rebuilt"));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setSaving(false);
    }
  };

  const commitTrim = async (next: ClipTrim | null) => {
    setSaving(true);
    setError(null);
    try {
      const updated = await updateRecordingTrim(detail.meta.id, next);
      onUpdated(updated);
      notify(t("editor.trimmed"));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setSaving(false);
    }
  };

  const commitSegments = async (next: ZoomSegment[]) => {
    setSaving(true);
    setError(null);
    try {
      const updated = await updateRecordingZoomSegments(detail.meta.id, next);
      onUpdated(updated);
      notify(t("editor.zoomSaved"));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setSaving(false);
    }
  };

  const removeSelectedZoom = () => {
    if (selectedZoom === null) return;
    const next = segments.filter((_, index) => index !== selectedZoom);
    setSegments(next);
    setSelectedZoom(null);
    void commitSegments(next);
  };

  const commitSubtitles = async (next: SubtitleCue[]) => {
    setSaving(true);
    setError(null);
    try {
      const updated = await updateRecordingSubtitles(detail.meta.id, next);
      onUpdated(updated);
      notify(t("subtitle.saved"));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setSaving(false);
    }
  };

  const localSubtitlesChange = (next: SubtitleCue[], commit: boolean) => {
    setSubtitles(next);
    if (commit) void commitSubtitles(next);
  };

  const importSubtitles = async (content: string) => {
    setSaving(true);
    setError(null);
    try {
      const updated = await importRecordingSubtitles(detail.meta.id, content);
      setSubtitles(updated.meta.subtitles ?? []);
      onUpdated(updated);
      notify(t("subtitle.imported"));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setSaving(false);
    }
  };

  const exportSubtitles = async () => {
    setSaving(true);
    setError(null);
    try {
      if (dirtySubtitles) {
        const updated = await updateRecordingSubtitles(detail.meta.id, subtitles);
        onUpdated(updated);
      }
      await exportRecordingSrt(detail.meta.id);
      notify(t("subtitle.exported"));
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setSaving(false);
    }
  };

  useEffect(() => {
    const handler = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      if (
        target instanceof HTMLInputElement ||
        target instanceof HTMLTextAreaElement ||
        target?.isContentEditable
      ) {
        return;
      }
      if (event.code === "Space") {
        event.preventDefault();
        toggle();
      } else if (event.code === "ArrowLeft") {
        setTimeMs((current) => Math.max(trim.startMs, current - 1000));
      } else if (event.code === "ArrowRight") {
        setTimeMs((current) => Math.min(trim.endMs, current + 1000));
      } else if ((event.code === "Delete" || event.code === "Backspace") && selectedZoom !== null) {
        event.preventDefault();
        removeSelectedZoom();
      } else if (event.code === "Escape") {
        if (exportOpen) setExportOpen(false);
        else onBack();
      }
    };
    window.addEventListener("keydown", handler);
    return () => window.removeEventListener("keydown", handler);
  });

  const localTrimChange = (next: ClipTrim, commit: boolean) => {
    setTrim(next);
    if (commit) void commitTrim(next);
  };

  const localSegmentsChange = (next: ZoomSegment[], commit: boolean) => {
    setSegments(next);
    if (commit) void commitSegments(next);
  };

  const addZoom = () => {
    const start = Math.max(trim.startMs, Math.min(trim.endMs - 200, timeMs));
    const end = Math.min(trim.endMs, start + 2000);
    const cursor = cursorAt(detail.meta.cursor, start, detail.meta.cursorOverlay);
    const next: ZoomSegment = {
      startMs: Math.round(start),
      endMs: Math.round(end),
      centerX: cursor?.x ?? 0.5,
      centerY: cursor?.y ?? 0.5,
      zoom: detail.meta.autoZoom.targetZoom || 1.6,
    };
    const updated = [...segments, next].sort((a, b) => a.startMs - b.startMs);
    setSelectedZoom(updated.indexOf(next));
    setSegments(updated);
    void commitSegments(updated);
  };

  const resetZoom = () => {
    void applyEffects(detail.meta.autoZoom, detail.meta.cursorOverlay, true);
  };

  return (
    <div className="view editor-view">
      <div className="editor-header">
        <button type="button" className="icon-button" onClick={onBack} title={t("editor.back")}>
          <Icon name="back" size={17} />
        </button>
        <div className="editor-title">
          <div className="editor-name">{localizedTitle(detail.meta.title, t("record.titlePrefix"))}</div>
          <div className="editor-sub">
            {detail.meta.width} × {detail.meta.height} · {detail.meta.fps} fps · {formatDuration(trimLength)} ·{" "}
            {t("editor.zoomWindows", { count: segments.length })}
          </div>
        </div>
        <div className="editor-header-actions">
          <button type="button" className="ghost-button" onClick={() => onReveal(detail.projectPath)}>
            <Icon name="folder" size={15} /> {t("editor.projectFile")}
          </button>
          <button
            type="button"
            className="primary-button"
            onClick={async () => {
              if (dirtySubtitles) await commitSubtitles(subtitles);
              setExportOpen(true);
            }}
          >
            <Icon name="export" size={15} /> {t("editor.export")}
          </button>
        </div>
      </div>

      {error && (
        <div className="inline-error">
          <Icon name="alert" size={16} /> {error}
        </div>
      )}

      <div className="editor-layout">
        <div className="editor-main">
          <PreviewStage
            detail={detail}
            timeMs={timeMs}
            playing={playing}
            subtitles={subtitles}
            onTogglePlay={toggle}
            onVideoTime={setTimeMs}
          />
          <div className="transport">
            <button type="button" className="transport-play" onClick={toggle} aria-label={playing ? "Pause" : "Play"}>
              <Icon name={playing ? "pause" : "play"} size={18} />
            </button>
            <span className="transport-time">{formatTimer(Math.max(0, timeMs - trim.startMs))}</span>
            <span className="transport-sep">/</span>
            <span className="transport-duration">{formatTimer(trimLength)}</span>
            <input
              className="transport-scrub"
              type="range"
              min={trim.startMs}
              max={trim.endMs}
              step={10}
              value={Math.min(trim.endMs, Math.max(trim.startMs, timeMs))}
              onChange={(event) => {
                setPlaying(false);
                setTimeMs(Number(event.target.value));
              }}
            />
          </div>
          <Timeline
            detail={detail}
            timeMs={timeMs}
            trim={trim}
            segments={segments}
            selectedZoom={selectedZoom}
            onSeek={(ms) => {
              setPlaying(false);
              setTimeMs(Math.max(trim.startMs, Math.min(trim.endMs, ms)));
            }}
            onTrimChange={(next, commit) => localTrimChange(next, commit)}
            onSegmentsChange={(next, commit) => localSegmentsChange(next, commit)}
            onSelectZoom={setSelectedZoom}
            onAddZoom={addZoom}
            onDeleteZoom={removeSelectedZoom}
            onResetZoom={resetZoom}
          />
        </div>
        <div className="editor-side">
          <div className="side-tabs" role="tablist">
            <button
              type="button"
              role="tab"
              aria-selected={sideTab === "effects"}
              className={`side-tab ${sideTab === "effects" ? "is-active" : ""}`}
              onClick={() => setSideTab("effects")}
            >
              <Icon name="settings" size={14} /> {t("editor.tabEffects")}
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={sideTab === "subtitles"}
              className={`side-tab ${sideTab === "subtitles" ? "is-active" : ""}`}
              onClick={() => setSideTab("subtitles")}
            >
              <Icon name="editor" size={14} /> {t("editor.tabSubtitles")}
              {subtitles.length > 0 && <span className="tab-count">{subtitles.length}</span>}
            </button>
          </div>
          {sideTab === "effects" ? (
            <Inspector
              detail={detail}
              saving={saving}
              timeMs={timeMs}
              trim={trim}
              segments={segments}
              selectedZoom={selectedZoom}
              onApply={(autoZoom, cursorOverlay, background, cameraOverlay) =>
                applyEffects(autoZoom, cursorOverlay, false, background, cameraOverlay)
              }
              onReveal={onReveal}
              onTrimChange={commitTrim}
              onSegmentsChange={commitSegments}
              onSelectZoom={setSelectedZoom}
              onAddZoom={addZoom}
              onResetZoom={resetZoom}
            />
          ) : (
            <SubtitlePanel
              cues={subtitles}
              timeMs={timeMs}
              trim={trim}
              saving={saving}
              dirty={dirtySubtitles}
              onChange={localSubtitlesChange}
              onSeek={(ms) => {
                setPlaying(false);
                setTimeMs(Math.max(trim.startMs, Math.min(trim.endMs, ms)));
              }}
              onImport={(content) => void importSubtitles(content)}
              onExport={() => void exportSubtitles()}
              onSave={() => void commitSubtitles(subtitles)}
              onError={setError}
            />
          )}
        </div>
      </div>

      {exportOpen && <ExportDialog detail={detail} onClose={() => setExportOpen(false)} onReveal={onReveal} />}

      {flash && (
        <div className="toast">
          <Icon name="check" size={15} /> {flash}
        </div>
      )}
    </div>
  );
}
