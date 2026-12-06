import { useEffect, useRef, useState, type PointerEvent } from "react";

import { useI18n } from "../i18n";
import type { StringKey } from "../i18n/strings";
import { clamp, hexToRgb, hsvToRgb, rgbToHex, rgbToHsv, type HSV } from "../lib/color";

export interface ColorPreset {
  name: string;
  hex: string;
  label: StringKey;
}

export const PRESETS: ColorPreset[] = [
  { name: "green", hex: "#35d17f", label: "settings.accentGreen" },
  { name: "cyan", hex: "#4cc9f0", label: "settings.accentCyan" },
  { name: "amber", hex: "#f5b942", label: "settings.accentAmber" },
  { name: "violet", hex: "#a78bfa", label: "settings.accentViolet" },
  { name: "red", hex: "#f0616d", label: "settings.accentRed" },
  { name: "blue", hex: "#58a6ff", label: "settings.accentBlue" },
];

export const PRESET_HEX: Record<string, string> = Object.fromEntries(
  PRESETS.map((preset) => [preset.name, preset.hex]),
);

interface Props {
  /** Selected preset name, or `custom`. */
  accent: string;
  /** Colour currently shown by the custom swatch. */
  hex: string;
  onAccent: (name: string) => void;
  onHex: (hex: string) => void;
  /** Preset swatches; defaults to the accent palette. */
  presets?: ColorPreset[];
  label?: StringKey;
  customLabel?: StringKey;
  /** Upper bound of the HSV value, used to keep a base tone dark. */
  maxValue?: number;
  variant?: "accent" | "base";
}

function normalizeHex(value: string): string | null {
  const raw = value.trim().replace(/^#/, "");
  if (!/^[0-9a-f]{6}$/i.test(raw)) return null;
  return `#${raw.toLowerCase()}`;
}

function boundHsv(next: HSV, maxValue?: number): HSV {
  return maxValue === undefined ? next : { ...next, v: Math.min(next.v, maxValue) };
}

/** Preset swatches plus an inline HSV picker for a custom colour. */
export function ColorPicker({
  accent,
  hex,
  onAccent,
  onHex,
  presets = PRESETS,
  label = "settings.accent",
  customLabel = "settings.customAccent",
  maxValue,
  variant = "accent",
}: Props) {
  const { t } = useI18n();
  const [hsv, setHsv] = useState<HSV>(() => boundHsv(rgbToHsv(hexToRgb(hex)), maxValue));
  const [hexDraft, setHexDraft] = useState(hex);
  const [open, setOpen] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  const square = useRef<HTMLDivElement>(null);

  useEffect(() => {
    setHsv(boundHsv(rgbToHsv(hexToRgb(hex)), maxValue));
    setHexDraft(hex);
  }, [hex, maxValue]);

  useEffect(() => {
    if (!open) return;
    const onDoc = (event: MouseEvent) => {
      if (root.current && !root.current.contains(event.target as Node)) setOpen(false);
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDoc);
    document.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDoc);
      document.removeEventListener("keydown", onKey);
    };
  }, [open]);

  // The debounce in the app state keeps the file writes off the drag path, so
  // the accent can preview live while the square is being dragged.
  const apply = (next: HSV) => {
    const bounded = boundHsv(next, maxValue);
    setHsv(bounded);
    const value = rgbToHex(hsvToRgb(bounded));
    setHexDraft(value);
    onHex(value);
  };

  const move = (event: PointerEvent<HTMLDivElement>) => {
    const box = square.current;
    if (!box) return;
    const rect = box.getBoundingClientRect();
    apply({
      ...hsv,
      s: clamp((event.clientX - rect.left) / rect.width, 0, 1),
      v: 1 - clamp((event.clientY - rect.top) / rect.height, 0, 1),
    });
  };

  const commitHex = () => {
    const value = normalizeHex(hexDraft);
    if (value) {
      apply(rgbToHsv(hexToRgb(value)));
      return;
    }
    setHexDraft(hex);
  };

  return (
    <div className="accent-control">
      <div className="accent-row" role="group" aria-label={t(label)}>
        {presets.map((preset) => (
          <button
            key={preset.name}
            type="button"
            className={
              "accent-dot" +
              (variant === "base" ? " base-dot" : "") +
              (accent === preset.name ? " active" : "")
            }
            style={{ ["--dot" as string]: preset.hex }}
            title={t(preset.label)}
            aria-label={t(preset.label)}
            aria-pressed={accent === preset.name}
            onClick={() => onAccent(preset.name)}
          />
        ))}
        <div className="color-pop-anchor" ref={root}>
          <button
            type="button"
            className={
              "accent-dot custom" +
              (variant === "base" ? " custom-base" : "") +
              (accent === "custom" ? " active" : "")
            }
            style={{ ["--dot" as string]: hex }}
            title={t(customLabel)}
            aria-label={`${t(customLabel)} ${hex}`}
            aria-expanded={open}
            onClick={() => setOpen(!open)}
          >
            <span className="accent-dot-ring" />
          </button>
          {open ? null : <span className="accent-hex">{hex}</span>}
          {open ? (
            <div className="color-pop">
              <div
                className="sv-square"
                ref={square}
                onPointerDown={(event) => {
                  event.currentTarget.setPointerCapture(event.pointerId);
                  move(event);
                }}
                onPointerMove={(event) => {
                  if (event.buttons === 1) move(event);
                }}
                style={{
                  background: `linear-gradient(to top, #000, transparent), linear-gradient(to right, #fff, hsl(${hsv.h} 100% 50%))`,
                }}
              >
                <div
                  className="sv-thumb"
                  style={{ left: `${hsv.s * 100}%`, top: `${(1 - hsv.v) * 100}%` }}
                />
              </div>
              <input
                className="range hue-range"
                type="range"
                min={0}
                max={360}
                step={1}
                value={hsv.h}
                style={{ ["--range-fill" as string]: `${(hsv.h / 360) * 100}%` }}
                onChange={(event) => apply({ ...hsv, h: Number(event.target.value) })}
                aria-label={t("settings.hue")}
              />
              <label className="hex-row">
                <span className="hex-hash">#</span>
                <input
                  className="ctl-num hex-input"
                  value={hexDraft.replace(/^#/, "")}
                  spellCheck={false}
                  aria-label={t("settings.hexColor")}
                  onChange={(event) => setHexDraft(event.target.value)}
                  onBlur={commitHex}
                  onKeyDown={(event) => {
                    if (event.key === "Enter") commitHex();
                  }}
                />
              </label>
            </div>
          ) : null}
        </div>
      </div>
    </div>
  );
}