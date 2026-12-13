import type { ReactNode } from "react";

import { useI18n } from "../i18n";
import { formatBytes } from "../lib/format";
import { KANJI_THEMES } from "../lib/themes";
import { useHub } from "../state/app-state";
import { useThemeName } from "./Icon";

/**
 * Decoration that only the EVA themes draw.
 *
 * These pieces are not a reskin of a generic panel: a status rail, a seven
 * segment readout and a honeycomb emblem are part of the console picture.
 * Every component checks the active theme and returns nothing elsewhere, so
 * the terminal, Windows 11 and glass themes keep their own layout.
 */

const SEGMENTS: Record<string, string> = {
  "0": "abcdef",
  "1": "bc",
  "2": "abged",
  "3": "abgcd",
  "4": "fgbc",
  "5": "afgcd",
  "6": "afgedc",
  "7": "abc",
  "8": "abcdefg",
  "9": "abcfgd",
};

const SEGMENT_NAMES = ["a", "b", "c", "d", "e", "f", "g"] as const;

/** A seven-segment numeral. The inactive bars stay visible, as on the panel. */
export function SegDisplay({ value }: { value: string }) {
  return (
    <span className="seg-display" role="img" aria-label={value}>
      {value.split("").map((character, index) =>
        character === ":" ? (
          <span key={index} className="seg-colon" aria-hidden>
            :
          </span>
        ) : (
          <span key={index} className="seg-digit" aria-hidden>
            {SEGMENT_NAMES.map((segment) => (
              <span
                key={segment}
                className={`seg seg-${segment}${
                  SEGMENTS[character]?.includes(segment) ? " on" : ""
                }`}
              />
            ))}
          </span>
        ),
      )}
    </span>
  );
}

const HEX_RADIUS = 4.2;
const HEX_STEP_X = 7.9;
const HEX_STEP_Y = 6.85;
const HEX_CENTRE = { x: 22, y: 20 };

function hexPoints(x: number, y: number): string {
  const points: string[] = [];
  for (let index = 0; index < 6; index += 1) {
    const angle = (Math.PI / 180) * (60 * index - 90);
    points.push(
      `${(x + HEX_RADIUS * Math.cos(angle)).toFixed(2)},${(
        y +
        HEX_RADIUS * Math.sin(angle)
      ).toFixed(2)}`,
    );
  }
  return points.join(" ");
}

const HEX_CELLS = [
  { x: HEX_CENTRE.x, y: HEX_CENTRE.y, tone: "core" },
  { x: HEX_CENTRE.x, y: HEX_CENTRE.y - HEX_STEP_Y, tone: "lit" },
  { x: HEX_CENTRE.x, y: HEX_CENTRE.y + HEX_STEP_Y, tone: "line" },
  { x: HEX_CENTRE.x - HEX_STEP_X, y: HEX_CENTRE.y, tone: "line" },
  { x: HEX_CENTRE.x + HEX_STEP_X, y: HEX_CENTRE.y, tone: "line" },
  { x: HEX_CENTRE.x - HEX_STEP_X / 2, y: HEX_CENTRE.y - HEX_STEP_Y, tone: "line" },
  { x: HEX_CENTRE.x + HEX_STEP_X / 2, y: HEX_CENTRE.y - HEX_STEP_Y, tone: "line" },
];

/** A small honeycomb plate: the field, reduced to an emblem. */
export function HexEmblem({ className }: { className?: string }) {
  const theme = useThemeName();
  if (!KANJI_THEMES.has(theme)) return null;
  return (
    <svg
      className={className ? `hex-emblem ${className}` : "hex-emblem"}
      viewBox="0 0 44 40"
      aria-hidden
      focusable="false"
    >
      {HEX_CELLS.map((cell, index) => (
        <polygon
          key={index}
          className={`hex-cell hex-${cell.tone}`}
          points={hexPoints(cell.x, cell.y)}
        />
      ))}
    </svg>
  );
}

const BARS = [
  "M7 1H43L38 6H12Z", "M44 3V39L41 42L38 38V9Z", "M44 85V49L41 46L38 50V79Z",
  "M7 87H43L38 82H12Z", "M6 85V49L9 46L12 50V79Z", "M6 3V39L9 42L12 38V9Z",
  "M10 44L14 41H36L40 44L36 47H14Z",
];

function EvaClock({ value }: { value: string }) {
  const extra = (value.length - 8) * 55;
  return (
    <svg className="seg-display" viewBox={`0 0 ${370 + extra} 88`} role="img" aria-label={value}>
      {value.split(":").map((pair, index) => (
        <g key={index} transform={`translate(${index ? index * 130 + extra : 0} 0)`}>
          {index > 0 && <><circle cx="-10" cy="29" r="4" /><circle cx="-10" cy="59" r="4" /></>}
          {[...pair].map((digit, i) => (
            <g key={i} transform={`translate(${i * 55 + 5} 0) skewX(-5)`}>
              {BARS.map((path, j) => (
                <path key={path} d={path} opacity={SEGMENTS[digit].includes(SEGMENT_NAMES[j]) ? 1 : 0.055} />
              ))}
            </g>
          ))}
        </g>
      ))}
    </svg>
  );
}

function clock(ms: number): string {
  const total = Math.max(0, Math.floor(ms / 1000));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor(total / 60) % 60;
  const seconds = total % 60;
  return [hours, minutes, seconds].map((part) => String(part).padStart(2, "0")).join(":");
}

function Plate({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="eva-plate">
      <span className="eva-plate-label">{label}</span>
      <span className="eva-plate-value">{children}</span>
    </div>
  );
}

/** The unit plate above the dashboard: state, mode and the live readouts. */
export function EvaStatusRail({ uptimeMs }: { uptimeMs: number | null }) {
  const theme = useThemeName();
  const { info, diagnostics, modules, systemMetrics } = useHub();
  const { t } = useI18n();

  if (!KANJI_THEMES.has(theme)) return null;

  const active = modules.filter((module) => module.status === "active").length;
  const cpu = systemMetrics ? Math.round(systemMetrics.cpuPercent) : null;
  const rss = diagnostics ? formatBytes(diagnostics.rssBytes) : "-";
  return (
    <section className="eva-rail" aria-label={t("home.runtime")}>
      <div className="eva-rail-head">
        <HexEmblem className="eva-rail-hex" />
        <span className="eva-rail-unit">{t("home.railUnit")}</span>
        <span className="eva-rail-state">
          <span className="eva-led" />
          {info ? t("status.ready") : t("settings.loading")}
        </span>
        <span className="grow" />
        <span className="eva-rail-version">core {info?.coreApiVersion ?? "-"}</span>
      </div>
      <div className="eva-rail-plates">
        <Plate label={t("home.version")}>{info?.version ?? "-"}</Plate>
        <Plate label={t("home.modules")}>
          {active}/{modules.length}
        </Plate>
        <Plate label={t("home.memory")}>{rss}</Plate>
        <div className="eva-plate eva-plate-meter">
          <span className="eva-plate-label">{t("home.cpu")}</span>
          <span className="eva-plate-value">
            {cpu === null ? "-" : `${cpu}%`}
            <span className="eva-plate-track" aria-hidden>
              <span style={{ width: `${Math.max(0, Math.min(100, cpu ?? 0))}%` }} />
            </span>
          </span>
        </div>
        <div className="eva-plate eva-plate-clock">
          <span className="eva-plate-label">{t("home.uptime")}</span>
          {uptimeMs === null ? (
            <span className="eva-plate-value">-</span>
          ) : (
            <EvaClock value={clock(uptimeMs)} />
          )}
        </div>
      </div>
    </section>
  );
}
