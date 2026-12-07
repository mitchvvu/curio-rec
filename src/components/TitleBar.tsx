import { getCurrentWindow } from "@tauri-apps/api/window";
import { isDesktop } from "../lib/api";
import { useI18n } from "../i18n";
import { useTheme } from "../theme";
import { Icon } from "./Icons";

function act(action: "minimize" | "maximize" | "close") {
  if (!isDesktop) return;
  const win = getCurrentWindow();
  if (action === "minimize") void win.minimize();
  if (action === "maximize") void win.toggleMaximize();
  if (action === "close") void win.close();
}

export function TitleBar({ subtitle }: { subtitle: string }) {
  const { t } = useI18n();
  const { resolved, setMode } = useTheme();
  return (
    <header className="titlebar" data-tauri-drag-region>
      <div className="titlebar-brand" data-tauri-drag-region>
        <span className="brand-mark">
          <svg viewBox="0 0 24 24" width="17" height="17" aria-hidden="true">
            <circle cx="12" cy="12" r="8.5" fill="none" stroke="currentColor" strokeWidth="2.2" />
            <circle cx="12" cy="12" r="3.4" fill="currentColor" />
          </svg>
        </span>
        <span className="brand-name">{t("app.name")}</span>
        <span className="brand-divider" />
        <span className="titlebar-subtitle">{subtitle}</span>
      </div>
      <div className="titlebar-drag" data-tauri-drag-region />
      <button
        type="button"
        className="titlebar-theme"
        title={t("settings.theme")}
        aria-label={t("settings.theme")}
        onClick={() => setMode(resolved === "dark" ? "light" : "dark")}
      >
        <Icon name={resolved === "dark" ? "sun" : "moon"} size={15} />
      </button>
      <div className="window-controls">
        <button type="button" className="window-button" onClick={() => act("minimize")} aria-label="Minimize">
          <Icon name="minimize" size={15} />
        </button>
        <button type="button" className="window-button" onClick={() => act("maximize")} aria-label="Maximize">
          <Icon name="maximize" size={13} />
        </button>
        <button type="button" className="window-button window-button-close" onClick={() => act("close")} aria-label="Close">
          <Icon name="close" size={15} />
        </button>
      </div>
    </header>
  );
}
