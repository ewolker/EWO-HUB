import { useState } from "react";

/** Preserve the cover box if a CDN rejects the image or a cached link expires. */
export function MusicCover({ url, kind, title = "" }: {
  url?: string | null;
  kind: "ui-track" | "ui-hero" | "player" | "ui-card";
  title?: string;
}) {
  const [failed, setFailed] = useState<string>();
  const cls = kind + "-cover";
  if (url && failed !== url) {
    return <img className={kind === "ui-card" ? undefined : cls} src={url} alt=""
      loading="lazy" decoding="async" draggable={false} onError={() => setFailed(url)} />;
  }
  const initial = title.match(/[\p{L}\p{N}]/u)?.[0]?.toUpperCase();
  return <span aria-hidden="true" className={kind === "ui-card" ? cls + "-empty" : cls + " " + cls + "-empty"}>
    {initial ?? "♪"}
  </span>;
}
