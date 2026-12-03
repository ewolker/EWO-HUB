interface ResourceMeterProps {
  label: string;
  value: string;
  percent: number;
  tone?: "default" | "accent" | "warn";
}

/** Thin bar that shows how much of a resource is in use. */
export function ResourceMeter({ label, value, percent, tone = "default" }: ResourceMeterProps) {
  const filled = Math.max(0, Math.min(100, percent));

  return (
    <div className="meter">
      <div className="meter-head">
        <span className="meter-label">{label}</span>
        <span className="meter-value">{value}</span>
      </div>
      <div className="meter-track">
        <div className={"meter-fill " + tone} style={{ width: filled + "%" }} />
      </div>
    </div>
  );
}
