import { useI18n } from "../i18n";
import { LOCALES, type Locale } from "../i18n/strings";

/** Compact language switch for the title bar. */
export function LocaleSwitch() {
  const { locale, setLocale } = useI18n();

  return (
    <div className="locale-switch" role="group" aria-label="language">
      {LOCALES.map((option: Locale) => (
        <button
          key={option}
          type="button"
          className={option === locale ? "locale-btn active" : "locale-btn"}
          onClick={() => setLocale(option)}
          aria-pressed={option === locale}
        >
          {option.toUpperCase()}
        </button>
      ))}
    </div>
  );
}
