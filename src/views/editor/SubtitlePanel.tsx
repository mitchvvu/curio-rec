import { useEffect, useMemo, useRef, useState, type ChangeEvent } from "react";
import type { ClipTrim, SubtitleCue } from "../../lib/api";
import { formatTimecode, parseTimecode } from "../../lib/format";
import { useI18n } from "../../i18n";
import { Icon } from "../../components/Icons";

export function SubtitlePanel({
  cues,
  timeMs,
  trim,
  saving,
  dirty,
  onChange,
  onSeek,
  onImport,
  onExport,
  onSave,
  onError,
}: {
  cues: SubtitleCue[];
  timeMs: number;
  trim: ClipTrim;
  saving: boolean;
  dirty: boolean;
  onChange: (cues: SubtitleCue[], commit: boolean) => void;
  onSeek: (ms: number) => void;
  onImport: (content: string) => void;
  onExport: () => void;
  onSave: () => void;
  onError: (message: string) => void;
}) {
  const { t } = useI18n();
  const fileInput = useRef<HTMLInputElement>(null);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [startText, setStartText] = useState("");
  const [endText, setEndText] = useState("");
  const [timeError, setTimeError] = useState<string | null>(null);

  const selectedIndex = cues.findIndex((cue) => cue.id === selectedId);
  const selected = selectedIndex >= 0 ? cues[selectedIndex] : null;

  useEffect(() => {
    if (!selected) {
      setStartText("");
      setEndText("");
      setTimeError(null);
      return;
    }
    setStartText(formatTimecode(selected.startMs));
    setEndText(formatTimecode(selected.endMs));
    setTimeError(null);
  }, [selected?.id, selected?.startMs, selected?.endMs]);

  const overlaps = useMemo(() => {
    const ordered = [...cues].sort((a, b) => a.startMs - b.startMs);
    return ordered.some((cue, index) => index > 0 && ordered[index - 1].endMs > cue.startMs);
  }, [cues]);

  const ordered = (next: SubtitleCue[]) => [...next].sort((a, b) => a.startMs - b.startMs);

  const commitCues = (next: SubtitleCue[]) => onChange(ordered(next), true);

  const addCue = () => {
    const id = cues.reduce((max, cue) => Math.max(max, cue.id), 0) + 1;
    const start = Math.max(
      trim.startMs,
      Math.min(Math.max(trim.startMs, trim.endMs - 500), Math.round(timeMs)),
    );
    const end = Math.min(trim.endMs, start + 2500);
    const cue: SubtitleCue = {
      id,
      startMs: start,
      endMs: Math.max(start + 100, end),
      text: t("subtitle.newText"),
    };
    setSelectedId(id);
    commitCues([...cues, cue]);
  };

  const removeCue = (index: number) => {
    const next = cues.filter((_, current) => current !== index);
    if (cues[index]?.id === selectedId) setSelectedId(null);
    commitCues(next);
  };

  const commitTimes = () => {
    if (!selected) return;
    const start = parseTimecode(startText);
    const end = parseTimecode(endText);
    if (start === null || end === null || end <= start) {
      setTimeError(t("subtitle.invalidTime"));
      return;
    }
    setTimeError(null);
    commitCues(
      cues.map((cue, index) =>
        index === selectedIndex ? { ...cue, startMs: start, endMs: end } : cue,
      ),
    );
  };

  const setStartAtPlayhead = () => {
    if (!selected) return;
    const start = Math.max(0, Math.min(Math.round(timeMs), selected.endMs - 100));
    commitCues(
      cues.map((cue, index) => (index === selectedIndex ? { ...cue, startMs: start } : cue)),
    );
  };

  const setEndAtPlayhead = () => {
    if (!selected) return;
    const end = Math.max(selected.startMs + 100, Math.round(timeMs));
    commitCues(
      cues.map((cue, index) => (index === selectedIndex ? { ...cue, endMs: end } : cue)),
    );
  };

  const updateText = (value: string) => {
    if (!selected) return;
    onChange(
      cues.map((cue, index) => (index === selectedIndex ? { ...cue, text: value } : cue)),
      false,
    );
  };

  const pickFile = async (event: ChangeEvent<HTMLInputElement>) => {
    const file = event.target.files?.[0];
    event.target.value = "";
    if (!file) return;
    try {
      const content = await file.text();
      setSelectedId(null);
      onImport(content);
    } catch {
      onError(t("subtitle.importError"));
    }
  };

  return (
    <aside className="inspector subtitle-panel">
      <div className="inspector-head">
        <div>
          <div className="eyebrow">{t("subtitle.eyebrow")}</div>
          <h2>{t("subtitle.title")}</h2>
        </div>
        <span
          className={`dirty-dot ${dirty ? "is-dirty" : ""}`}
          title={dirty ? t("subtitle.unsaved") : t("subtitle.savedState")}
        />
      </div>

      <div className="inspector-button-row subtitle-toolbar">
        <button
          type="button"
          className="mini-button"
          onClick={() => fileInput.current?.click()}
          disabled={saving}
        >
          <Icon name="editor" size={13} /> {t("subtitle.import")}
        </button>
        <button
          type="button"
          className="mini-button"
          onClick={onExport}
          disabled={saving || cues.length === 0}
        >
          <Icon name="export" size={13} /> {t("subtitle.export")}
        </button>
        <button type="button" className="mini-button" onClick={addCue} disabled={saving}>
          <Icon name="zoom" size={13} /> {t("subtitle.add")}
        </button>
        <input
          ref={fileInput}
          type="file"
          accept=".srt,text/plain"
          hidden
          onChange={(event) => void pickFile(event)}
        />
      </div>

      <p className="section-note">{t("subtitle.note")}</p>

      <div className="subtitle-list">
        {cues.length === 0 && <div className="lane-empty static">{t("subtitle.empty")}</div>}
        {cues.map((cue, index) => {
          const active = timeMs >= cue.startMs && timeMs < cue.endMs;
          return (
            <div
              key={cue.id}
              className={`subtitle-row ${cue.id === selectedId ? "is-selected" : ""} ${
                active ? "is-active" : ""
              }`}
            >
              <button
                type="button"
                className="subtitle-row-main"
                onClick={() => {
                  setSelectedId(cue.id);
                  onSeek(cue.startMs);
                }}
              >
                <span className="subtitle-row-head">
                  <span className="subtitle-index">{index + 1}</span>
                  <span className="subtitle-time">
                    {formatTimecode(cue.startMs)} → {formatTimecode(cue.endMs)}
                  </span>
                </span>
                <span className="subtitle-preview">
                  {cue.text.split("\n")[0] || t("subtitle.placeholder")}
                </span>
              </button>
              <button
                type="button"
                className="icon-button danger"
                title={t("subtitle.delete")}
                disabled={saving}
                onClick={() => removeCue(index)}
              >
                <Icon name="trash" size={13} />
              </button>
            </div>
          );
        })}
      </div>

      {overlaps && <p className="section-note subtitle-warning">{t("subtitle.overlaps")}</p>}

      {selected && (
        <section className="inspector-section subtitle-form">
          <div className="section-title">
            <span>
              <Icon name="editor" size={15} /> {t("subtitle.cue", { index: selectedIndex + 1 })}
            </span>
          </div>

          <div className="subtitle-time-grid">
            <label className="subtitle-field">
              <span>{t("subtitle.start")}</span>
              <input
                value={startText}
                onChange={(event) => setStartText(event.target.value)}
                onBlur={commitTimes}
                onKeyDown={(event) => {
                  if (event.key === "Enter") event.currentTarget.blur();
                }}
              />
            </label>
            <label className="subtitle-field">
              <span>{t("subtitle.end")}</span>
              <input
                value={endText}
                onChange={(event) => setEndText(event.target.value)}
                onBlur={commitTimes}
                onKeyDown={(event) => {
                  if (event.key === "Enter") event.currentTarget.blur();
                }}
              />
            </label>
          </div>
          <p className="section-note">{t("subtitle.timeHint")}</p>
          {timeError && <p className="section-note subtitle-warning">{timeError}</p>}

          <div className="inspector-button-row">
            <button
              type="button"
              className="mini-button"
              onClick={setStartAtPlayhead}
              disabled={saving}
            >
              {t("subtitle.setStart")}
            </button>
            <button
              type="button"
              className="mini-button"
              onClick={setEndAtPlayhead}
              disabled={saving}
            >
              {t("subtitle.setEnd")}
            </button>
            <button
              type="button"
              className="mini-button"
              onClick={() => removeCue(selectedIndex)}
              disabled={saving}
            >
              <Icon name="trash" size={13} /> {t("common.delete")}
            </button>
          </div>

          <label className="subtitle-field subtitle-text-field">
            <span>{t("subtitle.text")}</span>
            <textarea
              value={selected.text}
              placeholder={t("subtitle.placeholder")}
              rows={3}
              onChange={(event) => updateText(event.target.value)}
              onBlur={() => commitCues(cues)}
              onKeyDown={(event) => {
                if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
                  event.currentTarget.blur();
                }
              }}
            />
          </label>

          <button
            type="button"
            className="primary-button wide subtitle-save"
            onClick={onSave}
            disabled={!dirty || saving}
          >
            <Icon name={saving ? "refresh" : "check"} size={15} />
            {saving ? t("subtitle.saving") : dirty ? t("subtitle.save") : t("subtitle.savedState")}
          </button>
        </section>
      )}
    </aside>
  );
}
