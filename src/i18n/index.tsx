import {
  createContext,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  type ReactNode,
} from "react";

import { useHub } from "../state/app-state";
import { LOCALES, STRINGS, type Locale, type StringKey } from "./strings";

interface I18nValue {
  locale: Locale;
  setLocale: (locale: Locale) => void;
  t: (key: StringKey, params?: Record<string, string | number>) => string;
}

const I18nContext = createContext<I18nValue | null>(null);

/** Falls back to Russian for an unknown locale value. */
function normalize(value: string): Locale {
  return (LOCALES as readonly string[]).includes(value) ? (value as Locale) : "ru";
}

/** Language of the system, used until the stored settings arrive. */
function systemLocale(): Locale {
  const language = typeof navigator === "undefined" ? "en" : navigator.language;
  return language.toLowerCase().startsWith("ru") ? "ru" : "en";
}

export function I18nProvider({ children }: { children: ReactNode }) {
  const { settings, saveSettings } = useHub();
  const locale = normalize(settings?.locale ?? systemLocale());

  useEffect(() => {
    document.documentElement.lang = locale;
  }, [locale]);

  const setLocale = useCallback(
    (next: Locale) => {
      if (!settings) return;
      void saveSettings({ ...settings, locale: next });
    },
    [settings, saveSettings],
  );

  const t = useCallback(
    (key: StringKey, params?: Record<string, string | number>) => {
      const table = STRINGS[locale] as Record<StringKey, string>;
      let text = table[key] ?? STRINGS.en[key] ?? key;
      if (params) {
        for (const [name, value] of Object.entries(params)) {
          text = text.split("{{" + name + "}}").join(String(value));
        }
      }
      return text;
    },
    [locale],
  );

  const value = useMemo(
    () => ({ locale, setLocale, t }),
    [locale, setLocale, t],
  );

  return <I18nContext.Provider value={value}>{children}</I18nContext.Provider>;
}

export function useI18n(): I18nValue {
  const value = useContext(I18nContext);
  if (!value) throw new Error("useI18n must be used inside I18nProvider");
  return value;
}
