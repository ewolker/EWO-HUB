import type { StringKey } from "../i18n/strings";

/**
 * Built-in themes.
 *
 * `accent` is the colour the theme itself draws with. A theme that names an
 * accent owns the accent setting: its palette is a single picture, and a
 * different accent would break the border tint, the glow and the alarm
 * contrast it was built around. The other themes leave the accent to the user.
 */
export interface BuiltinTheme {
  id: string;
  label: StringKey;
  note: StringKey;
  accent: string | null;
}

export const BUILTIN_THEMES: readonly BuiltinTheme[] = [
  { id: "terminal", label: "settings.themeTerminal", note: "settings.themeTerminalNote", accent: null },
  { id: "win11", label: "settings.themeWin11", note: "settings.themeWin11Note", accent: null },
  { id: "glass", label: "settings.themeGlass", note: "settings.themeGlassNote", accent: null },
  { id: "eva", label: "settings.themeEva", note: "settings.themeEvaNote", accent: "#f08724" },
  {
    id: "eva-modern",
    label: "settings.themeEvaModern",
    note: "settings.themeEvaModernNote",
    accent: "#d5b465",
  },
];

/** The accent a theme draws with, or `null` when the user chooses it. */
export function themeAccent(theme: string): string | null {
  return BUILTIN_THEMES.find((item) => item.id === theme)?.accent ?? null;
}

/** Themes that overlay a film pass (grain and vignette) on the interface. */
export const FX_THEMES: ReadonlySet<string> = new Set(["eva-modern"]);

/** Themes that print kanji as decoration next to a Latin label. */
export const KANJI_THEMES: ReadonlySet<string> = new Set(["eva", "eva-modern"]);
