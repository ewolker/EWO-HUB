/**
 * Terminal style wordmark built from monospace block characters.
 *
 * Every line has the same number of cells and the element keeps
 * `white-space: pre`, so the letters stay on one grid at any window size
 * or interface scale. Block glyphs are used instead of random ASCII
 * punctuation because they keep the strokes solid and evenly thick.
 */
const WORDMARK = [
  "██  ██  ██  ██  ██████",
  "██  ██  ██  ██  ██  ██",
  "██████  ██  ██  ██████",
  "██  ██  ██  ██  ██  ██",
  "██  ██  ██████  ██████",
].join("\n");

export function HubLogo() {
  return (
    <pre className="ascii-logo" role="img" aria-label="EWO HUB">
      {WORDMARK}
    </pre>
  );
}
