import { useI18n } from "../i18n";
import type { StringKey } from "../i18n/strings";
import { KANJI_THEMES } from "../lib/themes";
import { useThemeName } from "./Icon";

/**
 * Decorative kanji of the EVA themes.
 *
 * The kanji is a picture, not a label: it repeats the meaning of the Latin
 * heading beside it, so it is hidden from assistive technology and simply
 * disappears in every other theme.
 */
export function Kanji({ k, className }: { k: StringKey; className?: string }) {
  const theme = useThemeName();
  const { t } = useI18n();
  if (!KANJI_THEMES.has(theme)) return null;
  return (
    <span className={className ? `kanji ${className}` : "kanji"} aria-hidden>
      {t(k)}
    </span>
  );
}
