import type { ReactNode } from "react";

import { Kanji } from "./Kanji";
import type { StringKey } from "../i18n/strings";

interface PanelProps {
  title: string;
  /** Decorative kanji of the EVA themes, shown after the title. */
  kanji?: StringKey;
  note?: string;
  children: ReactNode;
  className?: string;
}

export function Panel({ title, kanji, note, children, className }: PanelProps) {
  return (
    <section className={className ? `panel ${className}` : "panel"}>
      <header className="panel-head">
        <span className="panel-title">
          {title}
          {kanji ? <Kanji k={kanji} className="panel-kanji" /> : null}
        </span>
        {note ? <span className="panel-note">{note}</span> : null}
      </header>
      <div className="panel-body">{children}</div>
    </section>
  );
}
