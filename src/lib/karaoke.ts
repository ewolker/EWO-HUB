import type { TimedLine } from "./types";

/** Timings may describe syllables or omit punctuation and spaces. Keep the line verbatim. */
export function activeWordRange(line: TimedLine, positionMs: number) {
  let cursor = 0;
  for (const word of line.words) {
    if (word.startMs > positionMs) break;
    const token = word.text.trim();
    if (!token) continue;
    const start = line.text.indexOf(token, cursor);
    if (start < 0) return null;
    cursor = start + token.length;
    if (positionMs < word.endMs) return { start, end: cursor };
  }
  return null;
}
