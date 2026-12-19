import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";

import { EditionToggle } from "../components/EditionToggle";
import { Icon } from "../components/Icon";
import { Kanji } from "../components/Kanji";
import { useI18n } from "../i18n";
import { hub, onCoreEvent, onModuleView } from "../lib/ipc";
import type { MediaState, ModuleView, UiNode } from "../lib/types";
import { errorMessage, useHub } from "../state/app-state";

// The renderer is loaded on demand, so the initial payload of the app stays
// small and a module interface is only built when it is opened.
const ModuleRenderer = lazy(() => import("../module-ui/ModuleView"));

function musicSection(node: UiNode | undefined): string | undefined {
  if (!node) return undefined;
  if (node.type === "tabs" && !node.chips) return node.items?.find((item) => item.active)?.action;
  if (node.type === "stack") {
    for (const child of node.children ?? []) {
      const section = musicSection(child);
      if (section) return section;
    }
  }
  return undefined;
}

export function ModulePage({ id, visible = true }: { id: string; visible?: boolean }) {
  const { modules, notify, refreshModules, route, navigate, setModuleLyrics } = useHub();
  const { t } = useI18n();
  const [view, setView] = useState<ModuleView | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const [working, setWorking] = useState(false);
  const [buildingMix, setBuildingMix] = useState(false);
  const { edition } = useHub();
  // Module calls are serialized: an input event may be queued right before the
  // action that reads it, and its answer must not overwrite the newer view.
  const pending = useRef<Promise<void>>(Promise.resolve());
  const queued = useRef(0);
  const lastMedia = useRef<string | null>(null);
  const consumedAction = useRef<string | null>(null);
  const openedArtistFrom = useRef<HTMLElement | null>(null);
  const visibleRef = useRef(visible);
  const wasHidden = useRef(!visible);
  visibleRef.current = visible;
  const music = id === "yandex.music";

  const info = modules.find((module) => module.id === id);
  const pendingAction =
    route.name === "module" && route.id === id ? route.action : undefined;
  const pendingToken =
    route.name === "module" && route.id === id ? route.token : undefined;
  const section = music ? musicSection(view?.ui ?? undefined) : undefined;
  useEffect(() => {
    if (route.name === "module" && route.id === id && !route.action && section && route.section !== section) {
      navigate({ ...route, section });
    }
  }, [route, id, section, navigate]);

  useEffect(() => {
    if (!visible) return;
    openedArtistFrom.current?.focus({ preventScroll: true });
    openedArtistFrom.current = null;
  }, [visible]);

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
        media.track?.source ?? "",
        media.track?.liked ?? false,
        media.station ?? "",
        media.station === "ewo:mix" ? media.revision : "",
        String(media.playing),
        media.error ?? "",
      ].join("|");
      if (signature === lastMedia.current) return;
      lastMedia.current = signature;
      if (!disposed && visibleRef.current) enqueue(() => hub.describe(id), false);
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

  useEffect(() => {
    if (visible && wasHidden.current) enqueue(() => hub.describe(id), false);
    wasHidden.current = !visible;
  }, [visible, id, enqueue]);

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

  // The player bar is outside the module page. Opening an album from the player
  // navigates here with a pending action; it is dispatched once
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
      <div className={music ? "page-head music-header" : "page-head"} data-index="05">
        <div>
          <h1 className="page-title">
            {info?.name ?? id}
            <Kanji k="decor.module" className="page-kanji" />
          </h1>
          {music ? null : <p className="page-subtitle">
            v{info?.version ?? "-"} · api {info?.apiVersion ?? "-"} · {info?.runtime ?? "wasm"} {t("module.sandbox")}
          </p>}
        </div>
        {music ? <EditionToggle /> : <span className={info?.status === "active" ? "badge badge-ok" : "badge"}>
          {info?.status ?? t("module.unknown")}
        </span>}
      </div>

      {failed ? <div className="ui-empty">{failed}</div> : null}
      {working ? <div className="mono-sm faint" role="status">{t(buildingMix ? "player.mixBuilding" : "module.working")}</div> : null}

      {!music ? <nav className="module-crumbs" aria-label={t("module.back")}>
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
          {t("module.back")}
        </button>
      </nav> : null}

      <Suspense fallback={<div className="ui-empty">{t("module.loading")}</div>}>
        {view ? <ModuleRenderer
          node={view.ui}
          allowTrackWave={id === "yandex.music"}
          edition={edition ?? undefined}
          onAction={(action, nodeId) => {
            if (id === "yandex.music" && ["wave:mix", "wave:play", "wave:restart"].includes(action)) {
              if (working) return;
              if (action === "wave:mix") {
                setBuildingMix(true);
                enqueue(async () => {
                  try {
                    return await hub.dispatch(id, { type: "action", id: nodeId, action });
                  } finally {
                    setBuildingMix(false);
                  }
                }, true);
                return;
              }
            }
            const artistId = id === "yandex.music" ? /^open:artist:(\d+)$/.exec(action)?.[1] : undefined;
            if (artistId) {
              openedArtistFrom.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
              const backLabel = section === "tab:wave" ? "wave" : section === "tab:library" ? "collection" : section === "tab:search" ? "search" : undefined;
              navigate({ name: "artist", artist: "", yandexId: artistId, back: { name: "module", id, section }, backLabel });
              return;
            }
            dispatch({ type: "action", id: nodeId, action });
          }}
          onInput={(nodeId, value) => void dispatch({ type: "input", id: nodeId, value })}
          onGrant={(permission) => void grant(permission)}
          onOpenUrl={(url) => {
            void hub.openExternal(url).catch((err) => notify(errorMessage(err)));
          }}
          onTimedLyrics={setModuleLyrics}
        /> : !failed && <div className="ui-empty" role="status">{t("module.loading")}</div>}
      </Suspense>
    </div>
  );
}
