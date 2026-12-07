import { useMemo, useState } from "react";
import type { RecordingSummary } from "../lib/api";
import { assetUrl } from "../lib/api";
import { formatDate, formatDuration, localizedTitle } from "../lib/format";
import { useI18n } from "../i18n";
import { Icon } from "../components/Icons";

export function LibraryView({
  recordings,
  loading,
  onOpen,
  onDelete,
  onReveal,
  onRecord,
}: {
  recordings: RecordingSummary[];
  loading: boolean;
  onOpen: (id: string) => void;
  onDelete: (id: string) => void;
  onReveal: (path?: string | null) => void;
  onRecord: () => void;
}) {
  const { t } = useI18n();
  const [query, setQuery] = useState("");

  const filtered = useMemo(
    () => recordings.filter((item) => item.title.toLowerCase().includes(query.trim().toLowerCase())),
    [recordings, query],
  );

  return (
    <div className="view library-view">
      <div className="view-header">
        <div>
          <div className="eyebrow">{t("library.eyebrow")}</div>
          <h1>{t("library.title")}</h1>
          <p className="view-sub">{t("library.subtitle")}</p>
        </div>
        <div className="header-actions">
          <label className="search-field">
            <Icon name="zoom" size={15} />
            <input value={query} onChange={(event) => setQuery(event.target.value)} placeholder={t("library.search")} />
          </label>
          <button type="button" className="primary-button" onClick={onRecord}>
            <Icon name="record" size={16} />
            {t("library.new")}
          </button>
        </div>
      </div>

      {loading && <div className="source-empty">{t("library.loading")}</div>}

      {!loading && filtered.length === 0 && (
        <div className="empty-state">
          <div className="empty-art">
            <span className="empty-ring ring-one" />
            <span className="empty-ring ring-two" />
            <Icon name="film" size={38} />
          </div>
          <h2>{recordings.length === 0 ? t("library.empty.title") : t("library.noMatch.title")}</h2>
          <p>{recordings.length === 0 ? t("library.empty.body") : t("library.noMatch.body")}</p>
          {recordings.length === 0 && (
            <button type="button" className="primary-button" onClick={onRecord}>
              <Icon name="record" size={16} />
              {t("library.empty.action")}
            </button>
          )}
        </div>
      )}

      <div className="library-grid">
        {filtered.map((item) => {
          const preview = assetUrl(item.previewPath);
          return (
            <article key={item.id} className="library-card">
              <button type="button" className="library-preview" onClick={() => onOpen(item.id)}>
                {preview ? (
                  <img src={preview} alt={localizedTitle(item.title, t("record.titlePrefix"))} />
                ) : (
                  <span className="library-fallback">
                    <Icon name="monitor" size={30} />
                  </span>
                )}
                <span className="library-duration">{formatDuration(item.durationMs)}</span>
                <span className="library-play"><Icon name="play" size={18} /></span>
              </button>
              <div className="library-body">
                <div className="library-title">{localizedTitle(item.title, t("record.titlePrefix"))}</div>
                <div className="library-meta">
                  {item.width} × {item.height} · {item.fps} fps · {formatDate(item.startedAt)}
                </div>
                <div className="library-actions">
                  <button type="button" className="mini-button" onClick={() => onOpen(item.id)}>
                    <Icon name="editor" size={14} /> {t("library.openEditor")}
                  </button>
                  <button
                    type="button"
                    className="icon-button"
                    title={t("library.folder")}
                    onClick={() => onReveal(item.projectPath)}
                  >
                    <Icon name="folder" size={15} />
                  </button>
                  <button type="button" className="icon-button danger" title={t("library.delete")} onClick={() => onDelete(item.id)}>
                    <Icon name="trash" size={15} />
                  </button>
                </div>
              </div>
            </article>
          );
        })}
      </div>
    </div>
  );
}
