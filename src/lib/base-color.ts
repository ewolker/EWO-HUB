import type { StringKey } from "../i18n/strings";
import { lighten, rgba } from "./color";

/**
 * Base tone of a theme: the colour the backgrounds and the text are derived
 * from. The accent stays a separate setting.
 */
export const DEFAULT_BASE_COLORS: Record<string, string> = {
  terminal: "#0a0c10",
  win11: "#141a26",
  glass: "#0c1017",
  eva: "#0b0708",
  "eva-modern": "#0f0f12",
};

export interface BasePreset {
  name: string;
  hex: string;
  label: StringKey;
}

/** Dark presets per theme. The first one is the standard tone. */
export const BASE_PRESETS: Record<string, BasePreset[]> = {
  terminal: [
    { name: "default", hex: DEFAULT_BASE_COLORS.terminal, label: "settings.baseColorDefault" },
    { name: "green", hex: "#0a1010", label: "settings.accentGreen" },
    { name: "violet", hex: "#100a10", label: "settings.accentViolet" },
    { name: "blue", hex: "#0a0e16", label: "settings.accentBlue" },
  ],
  win11: [
    { name: "default", hex: DEFAULT_BASE_COLORS.win11, label: "settings.baseColorDefault" },
    { name: "warm", hex: "#1c1714", label: "settings.baseColorWarm" },
    { name: "cool", hex: "#101a24", label: "settings.baseColorCool" },
    { name: "violet", hex: "#171326", label: "settings.accentViolet" },
  ],
  glass: [
    { name: "default", hex: DEFAULT_BASE_COLORS.glass, label: "settings.baseColorDefault" },
    { name: "green", hex: "#0c1512", label: "settings.accentGreen" },
    { name: "violet", hex: "#120c17", label: "settings.accentViolet" },
    { name: "blue", hex: "#0a121c", label: "settings.accentBlue" },
  ],
  eva: [
    { name: "default", hex: DEFAULT_BASE_COLORS.eva, label: "settings.baseColorDefault" },
    { name: "warm", hex: "#120b09", label: "settings.baseColorWarm" },
    { name: "cool", hex: "#08080e", label: "settings.baseColorCool" },
    { name: "green", hex: "#08110c", label: "settings.accentGreen" },
  ],
  "eva-modern": [
    { name: "default", hex: DEFAULT_BASE_COLORS["eva-modern"], label: "settings.baseColorDefault" },
    { name: "warm", hex: "#16120c", label: "settings.baseColorWarm" },
    { name: "cool", hex: "#0c1016", label: "settings.baseColorCool" },
    { name: "violet", hex: "#12101a", label: "settings.accentViolet" },
  ],
};

interface BaseProfile {
  shell: number;
  panel: number;
  raised: number;
  hover: number;
  active: number;
  border: number;
  borderStrong: number;
  scrim: number;
}

/**
 * Alpha values mirror the theme tokens. Keeping them here means a custom base
 * colour does not turn the translucent themes into opaque ones.
 */
const PROFILES: Record<string, BaseProfile> = {
  terminal: {
    shell: 1,
    panel: 0.85,
    raised: 0.9,
    hover: 0.8,
    active: 0.85,
    border: 1,
    borderStrong: 1,
    scrim: 0.78,
  },
  win11: {
    shell: 1,
    panel: 0.8,
    raised: 0.85,
    hover: 0.75,
    active: 0.8,
    border: 1,
    borderStrong: 1,
    scrim: 0.74,
  },
  glass: {
    shell: 0.58,
    panel: 0.55,
    raised: 0.7,
    hover: 0.5,
    active: 0.6,
    border: 0.4,
    borderStrong: 0.55,
    scrim: 0.62,
  },
  eva: {
    shell: 1,
    panel: 0.9,
    raised: 0.94,
    hover: 0.82,
    active: 0.9,
    border: 1,
    borderStrong: 1,
    scrim: 0.82,
  },
  "eva-modern": {
    shell: 1,
    panel: 1,
    raised: 1,
    hover: 1,
    active: 1,
    border: 1,
    borderStrong: 1,
    scrim: 0.82,
  },
};

export const BASE_TOKENS = [
  "--bg-root",
  "--bg-shell",
  "--bg-panel",
  "--bg-raised",
  "--bg-hover",
  "--bg-active",
  "--text",
  "--text-dim",
  "--text-faint",
  "--border",
  "--border-strong",
  "--scrim",
] as const;

function paint(hex: string, alpha: number): string {
  return alpha >= 1 ? hex : rgba(hex, alpha);
}

/** Applies the user base colour on top of the active theme palette. */
export function applyBaseColor(root: HTMLElement, base: string | undefined, theme: string): void {
  if (!base) {
    BASE_TOKENS.forEach((key) => root.style.removeProperty(key));
    return;
  }

  const profile = PROFILES[theme] ?? PROFILES.terminal;
  root.style.setProperty("--bg-root", base);
  root.style.setProperty("--bg-shell", paint(lighten(base, 0.02), profile.shell));
  root.style.setProperty("--bg-panel", paint(lighten(base, 0.05), profile.panel));
  root.style.setProperty("--bg-raised", paint(lighten(base, 0.1), profile.raised));
  root.style.setProperty("--bg-hover", paint(lighten(base, 0.14), profile.hover));
  root.style.setProperty("--bg-active", paint(lighten(base, 0.19), profile.active));
  root.style.setProperty("--text", lighten(base, 0.78));
  root.style.setProperty("--text-dim", lighten(base, 0.56));
  root.style.setProperty("--text-faint", lighten(base, 0.38));
  root.style.setProperty("--border", paint(lighten(base, 0.18), profile.border));
  root.style.setProperty("--border-strong", paint(lighten(base, 0.3), profile.borderStrong));
  root.style.setProperty("--scrim", rgba(base, profile.scrim));
}
