import { useEffect } from "react";

import { useI18n } from "../i18n";
import { useHub } from "../state/app-state";

export function Toast() {
  const { error, toastAction, toastTone, notify } = useHub();
  const { t } = useI18n();

  useEffect(() => {
    if (!error) return;
    const timer = window.setTimeout(() => notify(null), 6000);
    return () => window.clearTimeout(timer);
  }, [error, notify]);

  if (!error) return null;

  return (
    <div
      className={toastTone === "ok" ? "toast toast-ok" : "toast"}
      role={toastTone === "ok" ? "status" : "alert"}
    >
      <div className="toast-head">
        <span>{t(toastTone === "ok" ? "toast.ok" : "toast.error")}</span>
        <button type="button" className="toast-close" onClick={() => notify(null)}>
          [x]
        </button>
      </div>
      <div>
        {error}
        {toastAction ? (
          <button
            type="button"
            className="toast-action"
            onClick={() => {
              toastAction.run();
              notify(null);
            }}
          >
            {toastAction.label}
          </button>
        ) : null}
      </div>
    </div>
  );
}
