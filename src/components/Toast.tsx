import { useEffect } from "react";

import { useI18n } from "../i18n";
import { useHub } from "../state/app-state";

export function Toast() {
  const { error, toastAction, notify } = useHub();
  const { t } = useI18n();

  useEffect(() => {
    if (!error) return;
    const timer = window.setTimeout(() => notify(null), 6000);
    return () => window.clearTimeout(timer);
  }, [error, notify]);

  if (!error) return null;

  return (
    <div className="toast" role="alert">
      <div className="toast-head">
        <span>{t("toast.error")}</span>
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
