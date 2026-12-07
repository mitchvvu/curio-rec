import { createContext, useCallback, useContext, useEffect, useMemo, useState, type ReactNode } from "react";
import { en, type MessageKey, type Messages } from "./en";
import { zh } from "./zh";

export const languages = [
  { code: "en", label: "English", messages: en },
  { code: "zh-CN", label: "中文", messages: zh },
] as const;

export type Locale = (typeof languages)[number]["code"];
export type { MessageKey };

const STORAGE_KEY = "curiorec.locale";

function detectLocale(): Locale {
  try {
    const saved = window.localStorage.getItem(STORAGE_KEY);
    if (saved && languages.some((language) => language.code === saved)) {
      return saved as Locale;
    }
  } catch {
    // localStorage can be unavailable; fall back to the system language.
  }
  return navigator.language.toLowerCase().startsWith("zh") ? "zh-CN" : "en";
}

function dictionary(locale: Locale): Messages {
  return languages.find((language) => language.code === locale)?.messages ?? en;
}

function interpolate(text: string, vars?: Record<string, string | number>): string {
  if (!vars) return text;
  return text.replace(/\{(\w+)\}/g, (match, key: string) => (key in vars ? String(vars[key]) : match));
}

interface I18nValue {
  locale: Locale;
  setLocale: (locale: Locale) => void;
  languages: { code: string; label: string }[];
  t: (key: MessageKey, vars?: Record<string, string | number>) => string;
}

const I18nContext = createContext<I18nValue | null>(null);

export function I18nProvider({ children }: { children: ReactNode }) {
  const [locale, setLocaleState] = useState<Locale>(() => detectLocale());

  useEffect(() => {
    document.documentElement.lang = locale;
    try {
      window.localStorage.setItem(STORAGE_KEY, locale);
    } catch {
      // Ignore storage failures; the current session still uses the chosen locale.
    }
  }, [locale]);

  const setLocale = useCallback((next: Locale) => setLocaleState(next), []);
  const t = useCallback(
    (key: MessageKey, vars?: Record<string, string | number>) => interpolate(dictionary(locale)[key] ?? en[key] ?? key, vars),
    [locale],
  );

  const value = useMemo<I18nValue>(
    () => ({
      locale,
      setLocale,
      languages: languages.map(({ code, label }) => ({ code, label })),
      t,
    }),
    [locale, setLocale, t],
  );

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

export function useI18n(): I18nValue {
  const value = useContext(I18nContext);
  if (!value) throw new Error("useI18n must be used inside I18nProvider");
  return value;
}
