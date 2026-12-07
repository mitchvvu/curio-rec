import type { AppInfo, RecordingSummary } from "../lib/api";
import { formatDuration, localizedTitle } from "../lib/format";
import { useI18n, type MessageKey } from "../i18n";
import { Icon, type IconName } from "./Icons";

export type View = "record" | "library" | "editor" | "settings";

const items: { id: View; label: MessageKey; icon: IconName; hint: MessageKey }[] = [
  { id: "record", label: "nav.record", icon: "record", hint: "nav.record.hint" },
  { id: "library", label: "nav.library", icon: "library", hint: "nav.library.hint" },
  { id: "editor", label: "nav.editor", icon: "editor", hint: "nav.editor.hint" },
  { id: "settings", label: "nav.settings", icon: "settings", hint: "nav.settings.hint" },
];

export function Sidebar({
  view,
  onChange,
  canEdit,
  recordings,
  activeId,
  onOpen,
  info,
  recording,
}: {
  view: View;
  onChange: (view: View) => void;
  canEdit: boolean;
  recordings: RecordingSummary[];
  activeId?: string | null;
  onOpen: (id: string) => void;
  info: AppInfo | null;
  recording: boolean;
}) {
  const { t } = useI18n();
  const recent = recordings.slice(0, 4);
  return (
    <aside className="sidebar">
      <nav className="sidebar-nav">
        {items.map((item) => {
          const disabled = item.id === "editor" && !canEdit;
          return (
            <button
              key={item.id}
              type="button"
              className={`nav-item ${view === item.id ? "is-active" : ""}`}
              disabled={disabled}
              onClick={() => onChange(item.id)}
            >
              <span className="nav-icon">
                <Icon name={item.icon} size={17} />
              </span>
              <span className="nav-copy">
                <span className="nav-label">{t(item.label)}</span>
                <span className="nav-hint">{t(item.hint)}</span>
              </span>
              {view === item.id && <span className="nav-dot" />}
            </button>
          );
        })}
      </nav>

      <div className="sidebar-section">
        <div className="sidebar-section-title">{t("nav.recent")}</div>
        {recent.length === 0 && <div className="sidebar-empty">{t("nav.empty")}</div>}
        <div className="recent-list">
          {recent.map((item) => (
            <button
              key={item.id}
              type="button"
              className={`recent-item ${activeId === item.id ? "is-active" : ""}`}
              onClick={() => onOpen(item.id)}
            >
              <span className="recent-thumb">
                <Icon name="film" size={15} />
              </span>
              <span className="recent-copy">
                <span className="recent-title">{localizedTitle(item.title, t("record.titlePrefix"))}</span>
                <span className="recent-meta">{formatDuration(item.durationMs)} · {item.fps} fps</span>
              </span>
            </button>
          ))}
        </div>
      </div>

      <div className="sidebar-footer">
        <div className={`engine-status ${recording ? "is-recording" : ""}`}>
          <span className="engine-dot" />
          <div>
            <div className="engine-title">{recording ? t("status.capturing") : t("status.engineReady")}</div>
            <div className="engine-sub">{info?.engine ?? "FilmCraft engine"}</div>
          </div>
        </div>
      </div>
    </aside>
  );
}
