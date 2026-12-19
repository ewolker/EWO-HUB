import { useI18n } from "../i18n";
import { useHub } from "../state/app-state";

export function EditionToggle() {
  const { t } = useI18n();
  const { edition, savingEdition, toggleEdition } = useHub();
  const active = edition === "uncensored";
  return (
    <button type="button" className={`btn btn-sm${active ? " btn-accent" : ""}`}
      disabled={edition === null || savingEdition} aria-pressed={active}
      title={t("player.originalModeHint")} onClick={() => void toggleEdition()}>
      {t("player.originalMode")}{active && <span aria-hidden="true"> ✓</span>}
    </button>
  );
}
