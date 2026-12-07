import type { AppInfo } from "../lib/api";
import { isDesktop } from "../lib/api";
import { useI18n } from "../i18n";
import { useTheme, type ThemeMode } from "../theme";
import { Icon } from "../components/Icons";

export function SettingsView({
  info,
  onReveal,
}: {
  info: AppInfo | null;
  onReveal: (path?: string | null) => void;
}) {
  const { t, locale, setLocale, languages } = useI18n();
  const { mode, setMode } = useTheme();
  const themes: { id: ThemeMode; key: "settings.themeSystem" | "settings.themeDark" | "settings.themeLight" }[] = [
    { id: "system", key: "settings.themeSystem" },
    { id: "dark", key: "settings.themeDark" },
    { id: "light", key: "settings.themeLight" },
  ];

  return (
    <div className="view settings-view">
      <div className="view-header">
        <div>
          <div className="eyebrow">{t("settings.eyebrow")}</div>
          <h1>{t("settings.title")}</h1>
          <p className="view-sub">{t("settings.subtitle")}</p>
        </div>
      </div>

      <div className="settings-grid">
        <section className="settings-card">
          <div className="section-title"><span><Icon name="folder" size={15} /> {t("settings.recordings")}</span></div>
          <div className="settings-path">{info?.recordingsDir ?? "…"}</div>
          <p className="section-note">{t("settings.recordingsNote")}</p>
          <button type="button" className="mini-button" onClick={() => onReveal(info?.recordingsDir)}>
            <Icon name="folder" size={14} /> {t("settings.showFolder")}
          </button>
        </section>

        <section className="settings-card">
          <div className="section-title"><span><Icon name="film" size={15} /> {t("settings.engine")}</span></div>
          <div className="settings-kv"><span>{t("settings.backend")}</span><strong>{info?.engine ?? "FilmCraft"}</strong></div>
          <div className="settings-kv"><span>{t("settings.projectFormat")}</span><strong>FilmCraft .fcproj (schema 19)</strong></div>
          <div className="settings-kv"><span>{t("settings.compatibility")}</span><strong>{t("settings.compatibilityValue")}</strong></div>
          <p className="section-note">{t("settings.engineNote")}</p>
        </section>

        <section className="settings-card">
          <div className="section-title"><span><Icon name="spark" size={15} /> {t("settings.build")}</span></div>
          <div className="settings-kv"><span>{t("settings.version")}</span><strong>{info?.version ?? "0.1.0"}</strong></div>
          <div className="settings-kv"><span>{t("settings.shell")}</span><strong>Tauri 2 + React</strong></div>
          <div className="settings-kv"><span>{t("settings.runtime")}</span><strong>{isDesktop ? t("settings.runtimeDesktop") : t("settings.runtimeBrowser")}</strong></div>
          <div className="settings-kv"><span>{t("settings.buildType")}</span><strong>{info?.debug ? t("settings.buildDebug") : t("settings.buildRelease")}</strong></div>
          <p className="section-note">{t("settings.buildNote")}</p>
        </section>

        <section className="settings-card">
          <div className="section-title"><span><Icon name={mode === "light" ? "sun" : "moon"} size={15} /> {t("settings.appearance")}</span></div>
          <p className="section-note">{t("settings.appearanceNote")}</p>
          <div className="settings-control-row">
            <span className="setting-label">{t("settings.theme")}</span>
            <div className="segmented">
              {themes.map((theme) => (
                <button key={theme.id} type="button" className={mode === theme.id ? "is-active" : ""} onClick={() => setMode(theme.id)}>
                  {t(theme.key)}
                </button>
              ))}
            </div>
          </div>
          <div className="settings-control-row">
            <span className="setting-label">{t("settings.language")}</span>
            <div className="segmented">
              {languages.map((language) => (
                <button
                  key={language.code}
                  type="button"
                  className={locale === language.code ? "is-active" : ""}
                  onClick={() => setLocale(language.code as typeof locale)}
                >
                  {language.label}
                </button>
              ))}
            </div>
          </div>
          <p className="section-note">{t("settings.languageNote")}</p>
        </section>
      </div>
    </div>
  );
}
