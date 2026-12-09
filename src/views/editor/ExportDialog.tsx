import { useEffect, useState } from "react";
import {
  exportStatus,
  startExport,
  type ExportFormat,
  type ExportStatus,
  type RecordingDetail,
} from "../../lib/api";
import { useI18n, type MessageKey } from "../../i18n";
import { Icon } from "../../components/Icons";

const formats: { id: ExportFormat; title: MessageKey; description: MessageKey; icon: "film" | "editor" | "play" | "export" }[] = [
  { id: "mp4", title: "export.mp4", description: "export.mp4Desc", icon: "play" },
  { id: "fcproj", title: "export.fcproj", description: "export.fcprojDesc", icon: "film" },
  { id: "xml", title: "export.xml", description: "export.xmlDesc", icon: "editor" },
  { id: "otio", title: "export.otio", description: "export.otioDesc", icon: "editor" },
  { id: "srt", title: "export.srt", description: "export.srtDesc", icon: "editor" },
  { id: "gif", title: "export.gif", description: "export.gifDesc", icon: "export" },
  { id: "mov", title: "export.mov", description: "export.movDesc", icon: "play" },
];

export function ExportDialog({
  detail,
  onClose,
  onReveal,
}: {
  detail: RecordingDetail;
  onClose: () => void;
  onReveal: (path?: string | null) => void;
}) {
  const { t } = useI18n();
  const [format, setFormat] = useState<ExportFormat>("mp4");
  const [includeEffects, setIncludeEffects] = useState(true);
  const [burnSubtitles, setBurnSubtitles] = useState(false);
  const [status, setStatus] = useState<ExportStatus>({ active: false, progress: 0, message: "" });
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    if (!status.active) return;
    let cancelled = false;
    const timer = window.setInterval(() => {
      void exportStatus()
        .then((next) => {
          if (!cancelled) setStatus(next);
        })
        .catch((cause) => {
          if (!cancelled) setError(cause instanceof Error ? cause.message : String(cause));
        });
    }, 400);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [status.active]);

  const begin = async () => {
    setError(null);
    setStatus({ active: true, progress: 0, message: t("export.working") });
    try {
      await startExport(detail.meta.id, format, includeEffects, burnSubtitles);
      setStatus(await exportStatus());
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
      setStatus({ active: false, progress: 0, message: "" });
    }
  };

  const isVideo = format === "mp4" || format === "gif" || format === "mov";
  const hasSubtitles = (detail.meta.subtitles?.length ?? 0) > 0;

  const statusText = (message: string) => {
    switch (message) {
      case "Preparing export…":
        return t("export.preparing");
      case "Writing FilmCraft project…":
        return t("export.writingProject");
      case "Writing OTIO timeline…":
        return t("export.writingOtio");
      case "Writing SRT subtitles…":
        return t("export.writingSrt");
      case "Writing Final Cut Pro 7 XML…":
        return t("export.writingXmeml");
      case "Rendering zoom and cursor…":
        return t("export.rendering");
      case "Encoding video…":
        return t("export.encoding");
      case "Export finished":
        return t("export.done");
      case "Export failed":
        return t("export.failed");
      default:
        return message;
    }
  };

  return (
    <div
      className="modal-backdrop"
      onPointerDown={(event) => {
        if (event.target === event.currentTarget && !status.active) onClose();
      }}
    >
      <div className="export-dialog" role="dialog" aria-modal="true" aria-label={t("export.title")}>
        <div className="export-head">
          <div>
            <div className="eyebrow">{t("editor.export")}</div>
            <h2>{t("export.title")}</h2>
            <p className="section-note">{t("export.subtitle")}</p>
          </div>
          <button type="button" className="icon-button" onClick={onClose} disabled={status.active} aria-label={t("export.close")}>
            <Icon name="close" size={16} />
          </button>
        </div>

        <div className="export-formats">
          {formats.map((item) => (
            <button
              key={item.id}
              type="button"
              className={`export-format ${format === item.id ? "is-selected" : ""}`}
              onClick={() => setFormat(item.id)}
              disabled={status.active}
            >
              <span className="export-format-icon"><Icon name={item.icon} size={17} /></span>
              <span>
                <span className="export-format-title">{t(item.title)}</span>
                <span className="export-format-desc">{t(item.description)}</span>
              </span>
            </button>
          ))}
        </div>

        {isVideo && (
          <div className="export-effects">
            <div>
              <div className="export-option-title">{t("export.includeEffects")}</div>
              <p className="section-note">{t("export.includeEffectsNote")}</p>
            </div>
            <button
              type="button"
              className={`mini-switch ${includeEffects ? "is-on" : ""}`}
              onClick={() => setIncludeEffects((value) => !value)}
              disabled={status.active}
              aria-pressed={includeEffects}
            >
              <span className="mini-switch-thumb" />
            </button>
          </div>
        )}

        {isVideo && hasSubtitles && (
          <div className="export-effects">
            <div>
              <div className="export-option-title">{t("export.burnSubtitles")}</div>
              <p className="section-note">{t("export.burnSubtitlesNote")}</p>
            </div>
            <button
              type="button"
              className={`mini-switch ${burnSubtitles ? "is-on" : ""}`}
              onClick={() => setBurnSubtitles((value) => !value)}
              disabled={status.active}
              aria-pressed={burnSubtitles}
            >
              <span className="mini-switch-thumb" />
            </button>
          </div>
        )}

        {isVideo && <p className="section-note export-ffmpeg">{t("export.ffmpegNote")}</p>}

        {(status.active || status.progress > 0 || status.outputPath || status.error) && (
          <div className="export-progress">
            <div className="export-progress-head">
              <span>{status.error ? t("export.failed") : status.active ? t("export.working") : t("export.done")}</span>
              <span>{t("export.progress", { value: Math.round(status.progress) })}</span>
            </div>
            <div className="progress-track">
              <span className="progress-fill" style={{ width: `${Math.max(2, Math.min(100, status.progress))}%` }} />
            </div>
            <div className="export-progress-message">{status.error ?? statusText(status.message)}</div>
            {status.notes && status.notes.length > 0 && (
              <ul className="export-notes">
                {status.notes.map((note, index) => (
                  <li key={index}>{note}</li>
                ))}
              </ul>
            )}
            {status.outputPath && (
              <button type="button" className="mini-button" onClick={() => onReveal(status.outputPath)}>
                <Icon name="folder" size={14} /> {t("export.showFile")}
              </button>
            )}
          </div>
        )}

        {error && (
          <div className="inline-error compact">
            <Icon name="alert" size={15} /> {error}
          </div>
        )}

        <div className="export-actions">
          <button type="button" className="ghost-button" onClick={onClose} disabled={status.active}>
            {t("export.close")}
          </button>
          <button type="button" className="primary-button" onClick={() => void begin()} disabled={status.active}>
            <Icon name={status.active ? "refresh" : "export"} size={16} />
            {status.active ? t("export.working") : t("export.start")}
          </button>
        </div>
      </div>
    </div>
  );
}

