import type { ReactNode } from "react";

interface PanelProps {
  title: string;
  note?: string;
  children: ReactNode;
  className?: string;
}

export function Panel({ title, note, children, className }: PanelProps) {
  return (
    <section className={className ? `panel ${className}` : "panel"}>
      <header className="panel-head">
        <span className="panel-title">{title}</span>
        {note ? <span className="panel-note">{note}</span> : null}
      </header>
      <div className="panel-body">{children}</div>
    </section>
  );
}
