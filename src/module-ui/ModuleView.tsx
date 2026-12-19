import { useEffect, useLayoutEffect, useRef, useState, type ReactElement } from "react";

import { Icon } from "../components/Icon";
import { MusicCover } from "../components/MusicCover";
import { CatalogSearch } from "../components/CatalogSearch";
import { MusicCollection } from "../components/MusicCollection";
import { SourceMark, TrackActions, TrackMenu, TrackMenuItems } from "../components/TrackRow";
import { useTrackWave } from "../lib/use-track-wave";
import { useI18n } from "../i18n";
import type { StringKey } from "../i18n/strings";
import type { CollectionTrack, Tone, TrackSearchEdition, UiNode, UiTimedLyrics } from "../lib/types";
import { hub } from "../lib/ipc";
import { errorMessage, useHub } from "../state/app-state";

interface Props {
  node: UiNode | null;
  edition?: TrackSearchEdition;
  onAction: (action: string, nodeId?: string) => void;
  onInput: (nodeId: string, value: string) => void;
  onGrant: (permission: string) => void;
  onOpenUrl: (url: string) => void;
  onTimedLyrics: (view: UiTimedLyrics) => void;
}

function toneClass(tone?: Tone): string {
  return tone && tone !== "default" ? `tone-${tone}` : "";
}

const playedAtFormat = new Intl.DateTimeFormat(undefined, {
  year: "numeric",
  month: "2-digit",
  day: "2-digit",
  hour: "2-digit",
  minute: "2-digit",
});

function formatPlayedAt(ms?: number): string {
  if (!ms || !Number.isFinite(ms)) return "";
  return playedAtFormat.format(new Date(ms));
}

/**
 * Renders the declarative UI tree produced by a sandboxed module.
 *
 * Modules never ship markup or scripts: they describe what they want to show
 * and the host renders it with its own components. That keeps the visual
 * language of every module identical and keeps third party code away from
 * the application window.
 */
export default function ModuleView({ node, edition, onAction, onInput, onGrant, onOpenUrl, onTimedLyrics, allowTrackWave }: Props & { allowTrackWave?: boolean }) {
  const { t } = useI18n();
  const wave = useTrackWave(onAction);
  const [draft, setDraft] = useState<string>();
  const { notify } = useHub();
  const queue = allowTrackWave ? (track: CollectionTrack) => {
    void hub.enqueueCollectionTracks([track]).then((state) => {
      if (state.error) throw new Error(state.error);
    }).catch((err) => notify(errorMessage(err), undefined, "error"));
  } : undefined;
  if (!node) {
    return <div className="ui-empty">{t("module.noView")}</div>;
  }
  return <>
    {wave.building ? <p role="status" className="mono-sm faint">{t("player.trackWaveBuilding")}</p> : null}
    {renderNode(node, { edition, onAction, onInput, onGrant, onOpenUrl, onTimedLyrics, t, wave: allowTrackWave ? wave : undefined, queue,
      draft, setDraft: allowTrackWave ? setDraft : undefined })}
  </>;
}

type Translate = (key: StringKey, params?: Record<string, string | number>) => string;

interface Handlers {
  draft?: string;
  setDraft?: (value?: string) => void;
  edition?: TrackSearchEdition;
  onAction: (action: string, nodeId?: string) => void;
  onInput: (nodeId: string, value: string) => void;
  onGrant: (permission: string) => void;
  onOpenUrl: (url: string) => void;
  onTimedLyrics: (view: UiTimedLyrics) => void;
  t: Translate;
  wave?: ReturnType<typeof useTrackWave>;
  queue?: (track: CollectionTrack) => void;
}

function ShelfTrack({ children }: { children: ReactElement[] }) {
  const ref = useRef<HTMLDivElement | null>(null);
  const [edges, setEdges] = useState({ overflow: false, start: true, end: true });
  useLayoutEffect(() => {
    const box = ref.current;
    if (!box) return;
    const update = () =>
      setEdges({
        overflow: box.scrollWidth > box.clientWidth + 1,
        start: box.scrollLeft <= 1,
        end: box.scrollLeft + box.clientWidth >= box.scrollWidth - 1,
      });
    update();
    box.addEventListener("scroll", update, { passive: true });
    const observer = new ResizeObserver(update);
    observer.observe(box);
    return () => {
      box.removeEventListener("scroll", update);
      observer.disconnect();
    };
  }, [children.length]);
  const scroll = (direction: number) => {
    const box = ref.current;
    if (!box) return;
    const reduced = document.documentElement.dataset.motion === "reduced";
    box.scrollBy({
      left: direction * Math.max(240, box.clientWidth / 2),
      behavior: reduced ? "auto" : "smooth",
    });
  };
  return (
    <div className={`ui-shelf-wrap${edges.overflow ? "" : " ui-shelf-static"}`}>
      {edges.overflow ? (
        <button
          type="button"
          className="ui-shelf-arrow"
          disabled={edges.start}
          onClick={() => scroll(-1)}
          aria-label="‹"
        >
          ‹
        </button>
      ) : null}
      <div className="ui-shelf-track" ref={ref}>
        {children}
      </div>
      {edges.overflow ? (
        <button
          type="button"
          className="ui-shelf-arrow"
          disabled={edges.end}
          onClick={() => scroll(1)}
          aria-label="›"
        >
          ›
        </button>
      ) : null}
    </div>
  );
}

function TimedLyricsView({
  node,
  onTimedLyrics,
}: {
  node: UiTimedLyrics;
  onTimedLyrics: (view: UiTimedLyrics) => void;
}) {
  useEffect(() => {
    onTimedLyrics(node);
  }, [node, onTimedLyrics]);
  return null;
}

function renderNode(node: UiNode, handlers: Handlers): ReactElement {
  switch (node.type) {
    case "stack": {
      const children = node.children ?? [];
      const field = handlers.draft !== undefined ? children.findIndex(child =>
        child.type === "panel" && child.children?.some(item => item.type === "input" && item.enterAction === "search")) : -1;
      const panel = children[field];
      const tabs = panel?.type === "panel" ? panel.children?.find(child => child.type === "tabs") : undefined;
      const filter = tabs?.type === "tabs" ? tabs.items?.find(item => item.active)?.action : undefined;
      const suggest = field >= 0 && filter !== "type:album" && filter !== "type:playlist" &&
        !children.some(child => child.type === "catalogSearch");
      return (
        <div
          className={`ui-stack ${node.dir === "horizontal" ? "horizontal" : "vertical"}`}
          style={node.gap ? { gap: `${node.gap}px` } : undefined}
        >
          {(suggest ? children.slice(0, field + 1) : children).map((child, index) => (
            <div
              key={child.id ?? index}
              style={{
                flex: node.dir === "horizontal" ? (child.grow ? "1 1 auto" : "0 0 auto") : "1 1 auto",
                minWidth: 0,
              }}
            >
              {renderNode(child, handlers)}
            </div>
          ))}
          {suggest && handlers.draft && <CatalogSearch query={handlers.draft} edition={handlers.edition}
            filter={filter === "type:artist" ? "artist" : filter === "type:track" ? "track" : "all"} />}
        </div>
      );
    }

    case "panel":
      return (
        <div className="ui-panel">
          {node.title ? (
            <div className="ui-panel-head">
              <span>{node.title}</span>
              {node.subtitle ? <span className="ui-panel-sub">{node.subtitle}</span> : null}
            </div>
          ) : null}
          <div className="ui-panel-body">
            {(node.children ?? []).map((child, index) => (
              <div key={child.id ?? index}>{renderNode(child, handlers)}</div>
            ))}
          </div>
        </div>
      );

    case "grid":
      return (
        <div
          className="ui-grid"
          style={{
            gridTemplateColumns: `repeat(${Math.max(1, Math.min(node.columns ?? 2, 4))}, minmax(0, 1fr))`,
          }}
        >
          {(node.children ?? []).map((child, index) => (
            <div key={child.id ?? index}>{renderNode(child, handlers)}</div>
          ))}
        </div>
      );

    case "heading":
      return <div className={`ui-heading ${toneClass(node.tone)}`}>{node.value}</div>;

    case "text":
      return (
        <div
          className={`ui-text ${node.size ?? "md"} ${toneClass(node.tone)}${
            node.icon ? " with-icon" : ""
          }`}
        >
          {node.icon ? <Icon name={node.icon} /> : null}
          {node.value}
        </div>
      );

    case "metric":
      return (
        <div className={`ui-metric ${toneClass(node.tone)}`}>
          <span className="ui-metric-label">{node.label}</span>
          <span className="ui-metric-value">
            {node.value}
            {node.unit ? <small>{node.unit}</small> : null}
          </span>
        </div>
      );

    case "kv":
      return (
        <dl className="kv">
          {(node.items ?? []).map((item) => (
            <div key={item.key} style={{ display: "contents" }}>
              <dt>{item.key}</dt>
              <dd>{item.value}</dd>
            </div>
          ))}
        </dl>
      );

    case "list":
      return (
        <div className="ui-list">
          {(node.items ?? []).map((item, index) => (
            <div key={`${item.title}-${index}`} className="ui-list-item">
              <span className={`ui-list-title ${toneClass(item.tone)}`}>{item.title}</span>
              {item.subtitle ? <span className="ui-list-sub">{item.subtitle}</span> : null}
              {item.badge ? (
                <span className="badge" style={{ marginLeft: "auto" }}>
                  {item.badge}
                </span>
              ) : null}
            </div>
          ))}
        </div>
      );

    case "table":
      return (
        <table className="ui-table">
          <thead>
            <tr>
              {(node.columns ?? []).map((column) => (
                <th key={column}>{column}</th>
              ))}
            </tr>
          </thead>
          <tbody>
            {(node.rows ?? []).map((row, index) => (
              <tr key={index}>
                {row.map((cell, cellIndex) => (
                  <td key={cellIndex}>{cell}</td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      );

    case "divider":
      return <div className="ui-divider" />;

    case "button": {
      const variant =
        node.variant === "accent" ? " btn-accent" : node.variant === "danger" ? " btn-danger" : "";
      // A button with an icon shows the glyph of the theme; the label of the
      // module stays the tooltip and the accessible name of the button.
      if (node.icon) {
        return (
          <button
            type="button"
            className={`btn btn-icon${variant}`}
            title={node.label}
            aria-label={node.label}
            aria-pressed={node.pressed}
            onClick={() => handlers.onAction(node.action ?? node.id ?? "", node.id)}
          >
            <Icon name={node.icon} />
          </button>
        );
      }
      return (
        <button
          type="button"
          className={`btn${variant}`}
          aria-pressed={node.pressed}
          onClick={() => handlers.onAction(node.action ?? node.id ?? "", node.id)}
        >
          {node.label}
        </button>
      );
    }

    case "input":
      return (
        <InputField
          node={node}
          onDraft={node.enterAction === "search" ? handlers.setDraft : undefined}
          onInput={handlers.onInput}
          onAction={handlers.onAction}
        />
      );

    case "log":
      return (
        <div className="ui-log">
          {(node.items ?? []).map((entry, index) => (
            <div key={index} className={`ui-log-line level-${(entry.level ?? "info").toLowerCase()}`}>
              <span className="ui-log-ts">{entry.ts ?? ""}</span>
              <span className="ui-log-msg">{entry.message}</span>
            </div>
          ))}
        </div>
      );

    case "badge":
      return <span className={`ui-badge ${toneClass(node.tone)}`}>{node.value}</span>;

    case "bar": {
      const max = node.max ?? 1;
      const ratio = Math.max(0, Math.min(1, (node.value ?? 0) / max));
      return (
        <div className="ui-bar">
          <div className="ui-bar-label">
            <span>{node.label}</span>
            <span>{Math.round(ratio * 100)}%</span>
          </div>
          <div className="ui-bar-track">
            <div className="ui-bar-fill" style={{ width: `${ratio * 100}%` }} />
          </div>
        </div>
      );
    }

    case "permission":
      return (
        <div className="ui-permission">
          <div className="ui-permission-text">
            <div className="ui-permission-title">
              {node.title ?? handlers.t("module.permissionTitle")}
            </div>
            <div className="ui-permission-desc">
              {node.description ??
                handlers.t("module.permissionDescription", {
                  permission: node.permission ?? "",
                })}
            </div>
          </div>
          <button
            type="button"
            className="btn btn-accent btn-sm"
            onClick={() => handlers.onGrant(node.permission ?? "")}
          >
            {handlers.t("module.grant")}
          </button>
        </div>
      );

    case "spacer":
      return <div style={{ height: 8 }} />;

    case "image": {
      const size = Math.max(24, Math.min(node.size ?? 40, 160));
      if (!node.src) {
        return <div className="ui-image ui-image-empty" style={{ width: size, height: size }} />;
      }
      return (
        <img
          className="ui-image"
          src={node.src}
          alt={node.alt ?? ""}
          width={size}
          height={size}
          loading="lazy"
          draggable={false}
        />
      );
    }

    case "link":
      return (
        <button
          type="button"
          className="btn btn-sm"
          onClick={() => handlers.onOpenUrl(node.href ?? "")}
        >
          {node.label ?? node.href ?? handlers.t("module.openLink")}
        </button>
      );

    case "tabs":
      return (
        <div className={`ui-tabs${node.chips ? " ui-tabs-chips" : ""}`} role="group" aria-label={handlers.t(node.chips ? "module.filters" : "module.sections")}>
          {(node.items ?? []).map((item) => (
            <button
              key={item.action}
              type="button"
              className={`ui-tab ${item.active ? "active" : ""}`}
              aria-pressed={Boolean(item.active)}
              onClick={() => {
                if (item.action.startsWith("type:")) handlers.setDraft?.(undefined);
                handlers.onAction(item.action);
              }}
            >
              {item.label}
            </button>
          ))}
        </div>
      );

    case "actions":
      return <TrackMenu label={node.label}>
        {node.items?.map((item) => <button key={item.action} type="button" className="track-menu-item" onClick={() => handlers.onAction(item.action)}>{item.label}</button>)}
      </TrackMenu>;

    case "hero":
      return (
        <section className="ui-hero">
          <MusicCover kind="ui-hero" url={node.cover} title={node.title} />
          <div className="ui-hero-body">
            {node.kicker ? <div className="ui-hero-kicker">{node.kicker}</div> : null}
            <h2 className="ui-hero-title">{node.title}</h2>
            {node.subtitle ? <div className="ui-hero-sub">{node.subtitle}</div> : null}
            {node.description ? <p className="ui-hero-desc">{node.description}</p> : null}
            <div className="ui-hero-actions">
              {node.badge ? <span className="ui-badge">{node.badge}</span> : null}
              {(node.actions ?? []).map((child, index) => (
                <div key={child.id ?? index}>{renderNode(child, handlers)}</div>
              ))}
            </div>
          </div>
        </section>
      );

    case "shelf":
      return (
        <section className="ui-shelf">
          <div className="ui-shelf-head">
            <div className="ui-shelf-titles">
              <span className="ui-shelf-title">{node.title}</span>
              {node.subtitle ? <span className="ui-shelf-sub">{node.subtitle}</span> : null}
            </div>
            {node.action ? (
              <button
                type="button"
                className="ui-shelf-more"
                onClick={() => handlers.onAction(node.action ?? "")}
              >
                {node.actionLabel ?? handlers.t("module.all")}
              </button>
            ) : null}
          </div>
          <ShelfTrack>
            {(node.children ?? []).map((child, index) => (
              <div className="ui-shelf-item" key={child.id ?? index}>
                {renderNode(child, handlers)}
              </div>
            ))}
          </ShelfTrack>
        </section>
      );

    case "card":
      return (
        <button
          type="button"
          className="ui-card"
          onClick={() => handlers.onAction(node.action ?? "")}
        >
          <span className="ui-card-cover">
            <MusicCover kind="ui-card" url={node.cover} title={node.title} />
            {node.badge ? <span className="ui-card-badge">{node.badge}</span> : null}
          </span>
          <span className="ui-card-title">{node.title}</span>
          {node.subtitle ? <span className="ui-card-sub">{node.subtitle}</span> : null}
        </button>
      );

    case "collection":
      return (
        <MusicCollection
          edition={handlers.edition}
          initialSection={node.section}
          onModuleAction={(action) => handlers.onAction(action)}
        />
      );

    case "catalogSearch": {
      const edition = handlers.edition ?? (node.uncensored ? "uncensored" : "standard");
      return <CatalogSearch key={edition} query={handlers.draft ?? node.query} edition={edition} allowAudio={node.allowAudio} />;
    }

    case "track": {
      const unavailable = node.unavailable && !(handlers.edition === "uncensored" && node.track?.source === "yandex");
      const action = (value?: string) => value ? () => handlers.onAction(value) : undefined;
      const play = action(node.playAction);
      const like = action(node.likeAction);
      const dislike = action(node.dislikeAction);
      const queue = node.track && handlers.queue ? () => { if (node.track) handlers.queue?.(node.track); } : undefined;
      const waveTrack = node.waveTrack ?? (node.waveAction?.startsWith("wave:track:") ? node.track : undefined);
      const wave = waveTrack && handlers.wave ? () => void handlers.wave?.start(waveTrack) : action(node.waveAction);
      return (
        <div className={`ui-track ${node.active ? "active" : ""}`}>
          <button
            type="button"
            className="ui-track-main"
            disabled={!play || unavailable || node.disliked}
            onClick={play}
            title={unavailable ? handlers.t("module.unknown") : handlers.t("player.play")}
          >
            <span className="ui-track-index" aria-hidden="true">
              {node.active ? ">" : (node.index ?? 0)}
            </span>
            <MusicCover kind="ui-track" url={node.cover} title={node.title} />
            <span className="ui-track-text">
              <span className="ui-track-title">{node.title}</span>
              <span className="ui-track-sub" title={node.subtitle}>{node.subtitle}</span>
            </span>
            {node.preview ? (
              <span className="ui-track-badge">{handlers.t("module.previewShort")}</span>
            ) : null}
            {unavailable ? (
              <span className="ui-track-badge">{handlers.t("module.unavailableShort")}</span>
            ) : null}
            {node.playedAt ? (
              <span className="ui-track-note" title={node.station ?? ""}>
                {formatPlayedAt(node.playedAt)}
              </span>
            ) : null}
          </button>
          {node.source && node.source !== "yandex" ? <SourceMark source={node.source} /> : null}
          <TrackActions
            duration={node.duration ?? "--:--"}
            onPlay={play}
            playDisabled={unavailable || node.disliked}
            liked={node.liked}
            disliked={node.disliked}
            onDislike={dislike}
            onLike={like}
            menuTitle={handlers.t("collection.actions")}
            menu={
               play || queue || wave || like || dislike || (handlers.wave && node.track) ? (
                 <TrackMenuItems track={handlers.wave ? node.track : undefined} play={play} queue={queue} wave={wave} like={like} dislike={dislike}
                   liked={node.liked} disliked={node.disliked} playDisabled={unavailable || node.disliked}
                  disabled={handlers.wave?.building} />
              ) : undefined
            }
          />
        </div>
      );
    }

    case "timedLyrics":
      return <TimedLyricsView node={node} onTimedLyrics={handlers.onTimedLyrics} />;

    default:
      return <div className="ui-empty">{handlers.t("module.unknownNode")}</div>;
  }
}

function InputField({
  onDraft,
  node,
  onInput,
  onAction,
}: {
  node: Extract<UiNode, { type: "input" }>;
  onDraft?: (value?: string) => void;
  onInput: (nodeId: string, value: string) => void;
  onAction: (action: string, nodeId?: string) => void;
}) {
  const [value, setValue] = useState(node.value ?? "");
  const latest = useRef(value);
  useEffect(() => () => onDraft?.(undefined), [onDraft]);
  const timer = useRef<number | null>(null);

  useEffect(
    () => () => {
      if (timer.current !== null) window.clearTimeout(timer.current);
    },
    [],
  );

  // Typing is sent after a short pause and immediately on blur or Enter, so a
  // click on "find" always sees the text that is on screen.
  const flush = () => {
    if (timer.current === null) return;
    window.clearTimeout(timer.current);
    timer.current = null;
    onInput(node.id ?? "", latest.current);
  };
  const submit = () => {
    flush();
    onDraft?.(undefined);
    if (node.enterAction) onAction(node.enterAction, node.id);
  };

  return (
    <form className="ui-input-form" role={node.submitLabel ? "search" : undefined} onSubmit={(event) => { event.preventDefault(); submit(); }}>
      {node.label ? <span className="faint mono-sm">{node.label}</span> : null}
      <input
        className="input grow"
        value={value}
        placeholder={node.placeholder}
        aria-label={node.label ?? node.placeholder}
        onChange={(event) => {
          const next = event.target.value;
          latest.current = next;
          onDraft?.(next);
          setValue(next);
          if (timer.current !== null) window.clearTimeout(timer.current);
          timer.current = window.setTimeout(() => {
            timer.current = null;
            onInput(node.id ?? "", latest.current);
          }, 220);
        }}
        onBlur={flush}
      />
      {node.submitLabel ? <button type="submit" className="btn btn-accent" disabled={!value.trim()}>{node.submitLabel}</button> : null}
    </form>
  );
}
