export type RGB = { r: number; g: number; b: number };
export type HSV = { h: number; s: number; v: number };
export const clamp = (n: number, a: number, b: number) => Math.min(b, Math.max(a, n));
export function hexToRgb(hex: string): RGB {
  const m = /^#?([0-9a-f]{6})$/i.exec(hex.trim());
  if (!m) return { r: 245, g: 185, b: 66 };
  const n = parseInt(m[1], 16);
  return { r: (n >> 16) & 255, g: (n >> 8) & 255, b: n & 255 };
}
export const rgbToHex = (c: RGB) => "#" + [c.r, c.g, c.b].map((v) => clamp(Math.round(v), 0, 255).toString(16).padStart(2, "0")).join("");
export function rgbToHsv(c: RGB): HSV {
  const r = c.r / 255, g = c.g / 255, b = c.b / 255;
  const max = Math.max(r, g, b), min = Math.min(r, g, b), d = max - min;
  let h = 0;
  if (d) { if (max === r) h = ((g - b) / d) % 6; else if (max === g) h = (b - r) / d + 2; else h = (r - g) / d + 4; h *= 60; if (h < 0) h += 360; }
  return { h, s: max ? d / max : 0, v: max };
}
export function hsvToRgb(c: HSV): RGB {
  const cc = c.v * c.s, x = cc * (1 - Math.abs(((c.h / 60) % 2) - 1)), m = c.v - cc;
  const [r, g, b] = c.h < 60 ? [cc, x, 0] : c.h < 120 ? [x, cc, 0] : c.h < 180 ? [0, cc, x] : c.h < 240 ? [0, x, cc] : c.h < 300 ? [x, 0, cc] : [cc, 0, x];
  return { r: (r + m) * 255, g: (g + m) * 255, b: (b + m) * 255 };
}
export const rgba = (hex: string, a: number) => { const { r, g, b } = hexToRgb(hex); return `rgba(${r}, ${g}, ${b}, ${a})`; };
/** Mixes a colour towards white; `amount` is the white share in 0..1. */
export function lighten(hex: string, amount: number): string {
  const { r, g, b } = hexToRgb(hex);
  const t = clamp(amount, 0, 1);
  const mix = (v: number) => clamp(Math.round(v + (255 - v) * t), 0, 255);
  return rgbToHex({ r: mix(r), g: mix(g), b: mix(b) });
}
