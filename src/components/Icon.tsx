import { useSyncExternalStore, type CSSProperties } from "react";

/**
 * Semantic names of interface actions.
 *
 * A component never draws a glyph itself: it names the action and the theme
 * decides how it looks. That keeps the visual language of the shell and of
 * every module in one place.
 */
export type IconName =
  | "like"
  | "dislike"
  | "undo"
  | "prev"
  | "play"
  | "pause"
  | "next"
  | "forward"
  | "volume"
  | "close"
  | "search"
  | "settings"
  | "home"
  | "modules"
  | "catalog"
  | "back"
  | "queue"
  | "lyrics"
  | "karaoke"
  | "wave"
  | "shuffle"
  | "repeat"
  | "collapse"
  | "expand"
  | "account"
  | "refresh"
  | "disconnect";

/** A glyph is either a character of the interface font or a vector path. */
export type Glyph = { t: string } | { p: string };

/**
 * A set may leave names out. A name a set does not draw falls back to the
 * terminal set, so a new theme only has to draw what it wants to change.
 */
export type IconSet = Partial<Record<IconName, Glyph>>;

/**
 * The terminal theme speaks in characters.
 *
 * Every glyph here is plain text or a symbol without an emoji variant, so no
 * icon is ever drawn by the Windows colour emoji font.
 */
const TERMINAL: IconSet = {
  like: { t: "<3" },
  dislike: { t: ">3" },
  undo: { t: "←" },
  prev: { t: "|<" },
  play: { t: "►" },
  pause: { t: "‖" },
  next: { t: ">|" },
  forward: { t: ">>" },
  volume: { t: "|)" },
  close: { t: "✕" },
  search: { t: "?" },
  settings: { t: "CFG" },
  home: { t: "⌂" },
  modules: { t: "▦" },
  catalog: { t: "▤" },
  back: { t: "←" },
  queue: { t: "≡" },
  lyrics: { t: "TXT" },
  karaoke: { t: "♪" },
  wave: { t: "≈" },
  shuffle: { t: "↔" },
  repeat: { t: "∞" },
  collapse: { t: "[<" },
  expand: { t: "[>]" },
  account: { t: "◎" },
  refresh: { t: "↻" },
  disconnect: { t: "⊘" },
};

/**
 * The modern themes speak in line art.
 *
 * The paths are drawn with the current text colour, so an icon always belongs
 * to the palette of its theme.
 */
const MODERN: IconSet = {
  like: { p: "M12 20.5C7 17 4 14.2 4 11a4 4 0 0 1 8-2 4 4 0 0 1 8 2c0 3.2-3 6-8 9.5z" },
  dislike: { p: "M12 20.5C7 17 4 14.2 4 11a4 4 0 0 1 8-2 4 4 0 0 1 8 2c0 3.2-3 6-8 9.5zM4.5 4.5l15 15" },
  undo: { p: "M4 9h11a5 5 0 0 1 0 10H9M4 9l4.5-4.5M4 9l4.5 4.5" },
  prev: { p: "M18 5v14M6 12l8-6v12z" },
  play: { p: "M9 6l9 6-9 6" },
  pause: { p: "M9 5v14M15 5v14" },
  next: { p: "M6 5v14M18 12l-8-6v12z" },
  forward: { p: "M6 6l6 6-6 6M14 6l6 6-6 6" },
  volume: { p: "M4 10v4h3l4 3.5v-11L7 10H4zM15 9.5a3.5 3.5 0 0 1 0 5M17.5 7a7 7 0 0 1 0 10" },
  close: { p: "M6 6l12 12M18 6L6 18" },
  search: { p: "M11 4a7 7 0 1 0 0 14 7 7 0 0 0 0-14M16.2 16.2 20 20" },
  settings: { p: "M4 7h16M4 12h16M4 17h16M8 5h2v4H8zM14 10h2v4h-2zM5 15h2v4H5z" },
  home: { p: "M4 11l8-7 8 7v8.5h-5.5V13H9.5v6.5H4z" },
  modules: { p: "M4 4h7v7H4zM13 4h7v7h-7zM4 13h7v7H4zM13 13h7v7h-7z" },
  catalog: { p: "M4 8h16l-1.2-3.5H5.2zM6 8v11.5h12V8M9.5 19.5V13h5v6.5" },
  back: { p: "M19 12H5M11 6l-6 6 6 6" },
  queue: { p: "M5 6h.01M5 12h.01M5 18h.01M9 6h11M9 12h11M9 18h11" },
  lyrics: { p: "M7 3.5h10v17H7zM9.5 8.5h5M9.5 12h5M9.5 15.5h3" },
  karaoke: { p: "M12 3.5a3 3 0 0 1 3 3v5a3 3 0 0 1-6 0v-5a3 3 0 0 1 3-3zM5.5 11.5a6.5 6.5 0 0 0 13 0M12 18v3" },
  wave: { p: "M7 8.5a5 5 0 0 0 0 7M12 5.5a9 9 0 0 0 0 13M17 8.5a5 5 0 0 1 0 7M4 12h1" },
  shuffle: { p: "M4 7h3.5L17 17h3M4 17h3.5l3-3.2M13.5 10.2 17 7h3M17 4l3 3-3 3M17 14l3 3-3 3" },
  repeat: { p: "M7 7h10a3 3 0 0 1 3 3v2M17 17H7a3 3 0 0 1-3-3v-2M17 4l3 3-3 3M7 20l-3-3 3-3" },
  collapse: { p: "M14 8l-4 4 4 4M4 5v14" },
  expand: { p: "M10 8l4 4-4 4M20 5v14" },
  account: { p: "M12 4a4 4 0 1 0 0 8 4 4 0 0 0 0-8M4.5 20a7.5 7.5 0 0 1 15 0" },
  refresh: { p: "M20 12a8 8 0 1 1-2.4-5.7M20 4v5h-5" },
  disconnect: { p: "M12 3.5a8.5 8.5 0 1 0 0 17 8.5 8.5 0 0 0 0-17M5.8 5.8l12.4 12.4" },
};

/** Shown when a name is not in any set: never an empty box. */
const FALLBACK: Glyph = { t: "•" };

/**
 * Which set a theme speaks.
 *
 * A new theme gets its own line here and, if it wants, its own glyphs. A
 * custom theme inherits the set of the base it was built on, because the
 * shell puts the base name into the theme attribute of the document.
 */
const THEME_SETS: Record<string, IconSet> = {
  terminal: TERMINAL,
  win11: MODERN,
  glass: MODERN,
  eva: TERMINAL,
  "eva-modern": MODERN,
};

/* ------------------------------------------------------------------ *
 * One subscription for every icon.
 * ------------------------------------------------------------------ */

type Listener = () => void;

const listeners = new Set<Listener>();
let observer: MutationObserver | null = null;
let currentTheme =
  typeof document === "undefined" ? "terminal" : document.documentElement.dataset.theme ?? "terminal";

function readTheme(): string {
  return document.documentElement.dataset.theme ?? "terminal";
}

function subscribe(listener: Listener): () => void {
  listeners.add(listener);
  if (!observer) {
    observer = new MutationObserver(() => {
      const next = readTheme();
      if (next === currentTheme) return;
      currentTheme = next;
      listeners.forEach((item) => item());
    });
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-theme"],
    });
  }
  return () => {
    listeners.delete(listener);
    if (listeners.size > 0 || !observer) return;
    observer.disconnect();
    observer = null;
  };
}

function getTheme(): string {
  return currentTheme;
}

/** Reads the active theme from the document, so every theme change is seen. */
export function useThemeName(): string {
  return useSyncExternalStore(subscribe, getTheme, getTheme);
}

function resolve(theme: string, name: string): Glyph {
  const set = THEME_SETS[theme];
  const glyph = set?.[name as IconName] ?? TERMINAL[name as IconName];
  return glyph ?? FALLBACK;
}

export interface IconProps {
  name: string;
  /** Overrides the default size in pixels. */
  size?: number;
  /** Accessible name. Without it the icon is decorative. */
  label?: string;
  className?: string;
  style?: CSSProperties;
}

/**
 * Draws the glyph of the active theme for a semantic action.
 *
 * The glyph inherits the colour of its surroundings: an icon never brings its
 * own colour, so it always belongs to the palette of the theme.
 */
export function Icon({ name, size, label, className, style }: IconProps) {
  const theme = useThemeName();
  const glyph = resolve(theme, name);
  const classes = className ? `icon ${className}` : "icon";
  // One custom property drives the box and the vector path inside it.
  const dimension = size
    ? ({ "--icon-box": `${size}px` } as CSSProperties)
    : undefined;

  if ("t" in glyph) {
    return (
      <span
        className={classes}
        style={{ ...dimension, ...style }}
        role={label ? "img" : undefined}
        aria-label={label}
        aria-hidden={label ? undefined : true}
        title={label}
      >
        {glyph.t}
      </span>
    );
  }

  return (
    <span
      className={classes}
      style={{ ...dimension, ...style }}
      role={label ? "img" : undefined}
      aria-label={label}
      aria-hidden={label ? undefined : true}
      title={label}
    >
      <svg
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth={1.75}
        strokeLinecap="round"
        strokeLinejoin="round"
      >
        {label ? <title>{label}</title> : null}
        <path d={glyph.p} />
      </svg>
    </span>
  );
}
