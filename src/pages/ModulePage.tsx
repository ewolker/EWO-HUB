import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";

import { Icon } from "../components/Icon";
import { LocalMusicPanel } from "../components/LocalMusicPanel";
import { useI18n } from "../i18n";
import { hub, onCoreEvent, onModuleView } from "../lib/ipc";
import type { MediaState, ModuleView } from "../lib/types";
import { errorMessage, useHub } from "../state/app-state";

// The renderer is loaded on demand, so the initial payload of the app stays
// small and a module interface is only built when it is opened.
const ModuleRenderer = lazy(() => import("../module-ui/ModuleView"));

export function ModulePage({ id }: { id: string }) {
  const { modules, notify, refreshModules, route, navigate, setModuleLyrics } = useHub();
  const { t } = useI18n();
  const [view, setView] = useState<ModuleView | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [working, setWorking] = useState(false);
  // Module calls are serialized: an input event may be queued right before the
  // action that reads it, and its answer must not overwrite the newer view.
  const pending = useRef<Promise<void>>(Promise.resolve());
  const queued = useRef(0);
  const lastMedia = useRef<string | null>(null);
  const consumedAction = useRef<string | null>(null);

  const info = modules.find((module) => module.id === id);
  const pendingAction =
    route.name === "module" && route.id === id ? route.action : undefined;
  const pendingToken =
    route.name === "module" && route.id === id ? route.token : undefined;

  const enqueue = useCallback(
    (task: () => Promise<ModuleView>, showWorking: boolean) => {
      if (showWorking) {
        queued.current += 1;
        setWorking(true);
      }
      pending.current = pending.current
        .then(async () => {
          setView(await task());
        })
        .catch((err) => {
          notify(errorMessage(err));
        })
        .finally(() => {
          if (!showWorking) return;
          queued.current -= 1;
          if (queued.current === 0) setWorking(false);
        });
    },
    [notify],
  );

  const dispatch = useCallback(
    (event: unknown) => {
      enqueue(() => hub.dispatch(id, event), true);
    },
    [enqueue, id],
  );

  useEffect(() => {
    let disposed = false;
    setFailed(null);
    setView(null);

    const unlisten = onModuleView((next) => {
      if (next.moduleId === id && !disposed) setView(next);
    });

    // The shared player lives outside the module, so a track change (for
    // example the host continuing a radio batch), a pause or a player error
    // has to refresh the view as well.
    const unlistenMedia = onCoreEvent((event) => {
      if (event.kind !== "media" || event.name !== "state") return;
      const media = event.payload as MediaState;
      if (media.owner !== id) return;
      const signature = [
        media.track?.id ?? "",
        media.station ?? "",
        String(media.playing),
        media.error ?? "",
      ].join("|");
      if (signature === lastMedia.current) return;
      lastMedia.current = signature;
      if (!disposed) enqueue(() => hub.describe(id), false);
    });

    void (async () => {
      try {
        const initial = await hub.activate(id);
        if (!disposed) setView(initial);
      } catch (err) {
        if (!disposed) setFailed(errorMessage(err));
      }
    })();

    return () => {
      disposed = true;
      void unlisten.then((off) => off());
      void unlistenMedia.then((off) => off());
      setModuleLyrics(null);
      void hub.deactivate(id);
    };
  }, [id, enqueue, notify, setModuleLyrics]);

  const grant = useCallback(
    async (permission: string) => {
      try {
        await hub.setPermission(id, permission, true);
        await refreshModules();
        setView(await hub.activate(id));
      } catch (err) {
        notify(errorMessage(err));
      }
    },
    [id, notify, refreshModules],
  );

  // The player bar is outside the module page. A click on the track title or
  // an artist name navigates here with a pending action; it is dispatched once
  // the module has returned its first view, then the action is cleared so a
  // re-render does not repeat it.
  useEffect(() => {
    if (!view || !pendingAction) return;
    const key = `${pendingToken ?? 0}:${pendingAction}`;
    if (consumedAction.current === key) return;
    consumedAction.current = key;
    dispatch({ type: "action", action: pendingAction });
    navigate({ name: "module", id });
  }, [view, pendingAction, pendingToken, dispatch, navigate, id]);

  return (
    <div className="page">
      <div className="page-head">
        <div>
          <h1 className="page-title">{info?.name ?? id}</h1>
          <p className="page-subtitle">
            v{info?.version ?? "-"} · api {info?.apiVersion ?? "-"} · {info?.runtime ?? "wasm"}{" "}
            {t("module.sandbox")}
          </p>
        </div>
        <span className={info?.status === "active" ? "badge badge-ok" : "badge"}>
          {info?.status ?? t("module.unknown")}
        </span>
      </div>

      {failed ? <div className="ui-empty">{failed}</div> : null}
      {working ? <div className="mono-sm faint">{t("module.working")}</div> : null}

      <nav className="module-crumbs" aria-label={t("module.back")}>
        <button
          type="button"
          className="crumb-link crumb-with-icon"
          onClick={() => navigate({ name: "modules" })}
        >
          <Icon name="modules" className="icon-sm" />
          {t("nav.modules")}
        </button>
        <span className="crumb-sep">/</span>
        <span>{info?.name ?? id}</span>
        <span className="grow" />
        <button
          type="button"
          className="crumb-link"
          data-tip={t("module.back")}
          aria-label={t("module.back")}
          onClick={() => void dispatch({ type: "action", action: "back" })}
        >
          <Icon name="back" className="icon-sm" />
        </button>
      </nav>

      {/* The local source belongs to the shell: the module never sees a path. */}
      {id === "yandex.music" ? <LocalMusicPanel /> : null}

      <Suspense fallback={<div className="ui-empty">{t("module.loading")}</div>}>
        <ModuleRenderer
          node={view?.ui ?? null}
          onAction={(action, nodeId) => void dispatch({ type: "action", id: nodeId, action })}
          onInput={(nodeId, value) => void dispatch({ type: "input", id: nodeId, value })}
          onGrant={(permission) => void grant(permission)}
          onOpenUrl={(url) => {
            void hub.openExternal(url).catch((err) => notify(errorMessage(err)));
          }}
          onTimedLyrics={setModuleLyrics}
        />
      </Suspense>
    </div>
  );
}
