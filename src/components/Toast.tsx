import { useI18n } from "../i18n";
import { useHub } from "../state/app-state";

export function Toast() {
  const { error, notify } = useHub();
  const { t } = useI18n();
  if (!error) return null;

  return (
    <div className="toast" role="alert">
      <div className="toast-head">
        <span>{t("toast.error")}</span>
        <button type="button" className="toast-close" onClick={() => notify(null)}>
          [x]
        </button>
      </div>
      <div>{error}</div>
    </div>
  );
}
