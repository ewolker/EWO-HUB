import { useEffect, useRef } from "react";

import { FX_THEMES } from "../lib/themes";
import { useHub } from "../state/app-state";
import { useThemeName } from "./Icon";

const GRAIN_FPS = 24;
const GRAIN_STRENGTH = 0.04;
const GRAIN_SIZE = 256;

let grainTile: string | null = null;

function makeNoise(period: number, seed: number): (x: number, y: number) => number {
  let state = seed;
  const values = Float32Array.from({ length: period * period }, () => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return state / 0x1_0000_0000;
  });

  return (x, y) => {
    const px = (x * period) / GRAIN_SIZE;
    const py = (y * period) / GRAIN_SIZE;
    const ix = Math.floor(px);
    const iy = Math.floor(py);
    const tx = px - ix;
    const ty = py - iy;
    const row = (index: number) =>
      values[index * period + ix] * (1 - tx) +
      values[index * period + ((ix + 1) % period)] * tx;
    return row(iy) * (1 - ty) + row((iy + 1) % period) * ty;
  };
}

/** Make the small seamless two-frequency film tile once for this webview. */
function getGrainTile(): string | null {
  if (grainTile) return grainTile;

  try {
    const canvas = document.createElement("canvas");
    canvas.width = GRAIN_SIZE;
    canvas.height = GRAIN_SIZE;
    const context = canvas.getContext("2d");
    if (!context) return null;

    const image = context.createImageData(GRAIN_SIZE, GRAIN_SIZE);
    const coarse = makeNoise(190, 1);
    const fine = makeNoise(284, 8);

    for (let y = 0; y < GRAIN_SIZE; y += 1) {
      for (let x = 0; x < GRAIN_SIZE; x += 1) {
        const pixel = (y * GRAIN_SIZE + x) * 4;
        const grain = (coarse(x, y) + fine(x, y) - 1) * 1.6;
        const channel = grain > 0 ? 255 : 0;
        image.data[pixel] = channel;
        image.data[pixel + 1] = channel;
        image.data[pixel + 2] = channel;
        image.data[pixel + 3] = Math.min(
          255,
          Math.round(Math.abs(grain) * GRAIN_STRENGTH * 255),
        );
      }
    }

    context.putImageData(image, 0, 0);
    grainTile = canvas.toDataURL("image/png");
    return grainTile;
  } catch {
    return null;
  }
}

/** Film grain and vignette pass used by EVA Modern. */
export function FxLayer() {
  const theme = useThemeName();
  const { settings } = useHub();
  const grainRef = useRef<HTMLDivElement>(null);
  const reducedMotion = settings?.reducedMotion ?? false;

  useEffect(() => {
    const grain = grainRef.current;
    if (!grain || !FX_THEMES.has(theme)) return;

    const image = getGrainTile();
    if (!image) return;
    grain.style.backgroundImage = `url("${image}")`;
    if (reducedMotion) return;

    let frame = 0;
    let lastGrainFrame = -1;
    const motion = matchMedia("(prefers-reduced-motion: reduce)");

    const animate = (now: number) => {
      const tick = Math.floor(now * GRAIN_FPS / 1000);
      if (tick !== lastGrainFrame) {
        lastGrainFrame = tick;
        const x = Math.floor(Math.random() * 128);
        const y = Math.floor(Math.random() * 128);
        grain.style.transform = `translate3d(-${x}px, -${y}px, 0)`;
      }
      frame = requestAnimationFrame(animate);
    };

    const sync = () => {
      cancelAnimationFrame(frame);
      if (!motion.matches && !document.hidden) frame = requestAnimationFrame(animate);
    };
    motion.addEventListener("change", sync);
    document.addEventListener("visibilitychange", sync);
    sync();
    return () => {
      cancelAnimationFrame(frame);
      motion.removeEventListener("change", sync);
      document.removeEventListener("visibilitychange", sync);
    };
  }, [reducedMotion, theme]);

  if (!FX_THEMES.has(theme)) return null;
  return (
    <div className="fx-layer" aria-hidden>
      <div className="fx-vignette" />
      <div ref={grainRef} className="fx-grain" />
    </div>
  );
}
