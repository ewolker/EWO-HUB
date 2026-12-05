import { useEffect, useRef, useState } from "react";

export function Toggle({ checked, onChange, label }: { checked: boolean; onChange: (v: boolean) => void; label: string }) {
  return <button type="button" role="switch" aria-checked={checked} aria-label={label}
    className={"switch" + (checked ? " on" : "")} onClick={() => onChange(!checked)} />;
}

export function Slider({ value, min, max, step, onChange, className = "" }: { value: number; min: number; max: number; step: number; onChange: (v: number) => void; className?: string }) {
  const fill = ((value - min) / (max - min)) * 100;
  return <input type="range" className={"range " + className} style={{ ["--range-fill" as string]: fill + "%" }}
    min={min} max={max} step={step} value={value} onChange={(e) => onChange(Number(e.target.value))} />;
}

export function NumberField({ value, min, max, onChange, unit }: { value: number; min: number; max: number; onChange: (v: number) => void; unit?: string }) {
  return <span className="srow-ctl">
    <input type="number" className="ctl-num" value={value} min={min} max={max}
      onChange={(e) => { const n = Math.round(Number(e.target.value)); if (Number.isFinite(n)) onChange(Math.min(max, Math.max(min, n))); }} />
    {unit ? <span className="ctl-unit mono-sm">{unit}</span> : null}
  </span>;
}

export function Select({ value, options, onChange, className = "" }: { value: string; options: { value: string; label: string }[]; onChange: (v: string) => void; className?: string }) {
  const [open, setOpen] = useState(false);
  const [idx, setIdx] = useState(0);
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    const onDoc = (e: MouseEvent) => { if (ref.current && !ref.current.contains(e.target as Node)) setOpen(false); };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
      if (e.key === "ArrowDown") setIdx((i) => Math.min(options.length - 1, i + 1));
      if (e.key === "ArrowUp") setIdx((i) => Math.max(0, i - 1));
      if (e.key === "Enter") { onChange(options[idx].value); setOpen(false); }
    };
    document.addEventListener("mousedown", onDoc); document.addEventListener("keydown", onKey);
    return () => { document.removeEventListener("mousedown", onDoc); document.removeEventListener("keydown", onKey); };
  }, [open, idx, options, onChange]);
  const cur = options.find((o) => o.value === value);
  return <div className={"sel " + className} ref={ref}>
    <button type="button" className="sel-btn" aria-haspopup="listbox" aria-expanded={open}
      onClick={() => { setIdx(Math.max(0, options.findIndex((o) => o.value === value))); setOpen(!open); }}>
      <span>{cur?.label ?? value}</span><span className="faint">▾</span>
    </button>
    {open && <div className="sel-list" role="listbox">
      {options.map((o, i) => <div key={o.value} role="option" aria-selected={o.value === value}
        className={"sel-opt" + (i === idx ? " active" : "")}
        onMouseEnter={() => setIdx(i)} onClick={() => { onChange(o.value); setOpen(false); }}>{o.label}</div>)}
    </div>}
  </div>;
}
