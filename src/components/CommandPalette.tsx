import { useEffect, useMemo, useRef, useState } from "react";

import { useI18n } from "../i18n";
import { useHub } from "../state/app-state";

interface Command {
  id: string;
  label: string;
  group: string;
  run: () => void;
}

export function CommandPalette() {
  const { t } = useI18n();
  const {
    overlay,
    setOverlay,
    navigate,
    transportPlaying,
    togglePlayback,
    controlMedia,
    setDockTab,
    ui,
    setSidebarCollapsed,
    modules,
    media,
  } = useHub();
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState(0);
  const inputRef = useRef<HTMLInputElement | null>(null);

  const commands = useMemo<Command[]>(() => {
    const canLike = (media?.track?.source ?? "yandex") === "yandex";
    const list: Command[] = [
      { id: "home", label: t("nav.home"), group: t("palette.sections"), run: () => navigate({ name: "home" }) },
      { id: "modules", label: t("nav.modules"), group: t("palette.sections"), run: () => navigate({ name: "modules" }) },
      { id: "store", label: t("nav.store"), group: t("palette.sections"), run: () => navigate({ name: "store" }) },
      { id: "settings", label: t("nav.settings"), group: t("palette.sections"), run: () => navigate({ name: "settings" }) },
      {
        id: "toggle",
        label: transportPlaying ? t("player.pause") : t("player.play"),
        group: t("palette.player"),
        run: togglePlayback,
      },
      { id: "next", label: t("player.next"), group: t("palette.player"), run: () => void controlMedia("next") },
      { id: "previous", label: t("player.previous"), group: t("palette.player"), run: () => void controlMedia("previous") },
      ...(canLike
        ? [{ id: "like", label: t("player.like"), group: t("palette.player"), run: () => void controlMedia("like") }]
        : []),
      { id: "shuffle", label: t("player.shuffle"), group: t("palette.player"), run: () => void controlMedia("shuffle") },
      { id: "repeat", label: t("player.repeat"), group: t("palette.player"), run: () => void controlMedia("repeat") },
      { id: "text", label: t("dock.text"), group: t("palette.panels"), run: () => setDockTab("text") },
      { id: "queue", label: t("dock.queue"), group: t("palette.panels"), run: () => setDockTab("queue") },
      {
        id: "sidebar",
        label: t("sidebar.toggle"),
        group: t("palette.panels"),
        run: () => setSidebarCollapsed(!ui.sidebarCollapsed),
      },
    ];
    const music = modules.find((module) => module.id === "yandex.music" && module.enabled);
    if (music) {
      list.push({
        id: "wave",
        label: t("player.wave"),
        group: music.name,
        run: () => navigate({ name: "module", id: music.id, action: "wave:toggle", token: Date.now() }),
      });
    }
    if (query.trim()) {
      const text = query.trim();
      list.push({
        id: "search",
        label: t("palette.search"),
        group: music?.name ?? t("nav.modules"),
        run: () =>
          navigate({
            name: "module",
            id: music?.id ?? "yandex.music",
            action: `search:${text}`,
            token: Date.now(),
          }),
      });
    }
    return list;
  }, [t, navigate, transportPlaying, togglePlayback, controlMedia, setDockTab, ui.sidebarCollapsed, setSidebarCollapsed, modules, media, query]);

  const visible = useMemo(() => {
    const needle = query.trim().toLowerCase();
    if (!needle) return commands;
    return commands.filter((command) => command.label.toLowerCase().includes(needle));
  }, [commands, query]);

  useEffect(() => {
    if (overlay !== "palette") return;
    setQuery("");
    setSelected(0);
    window.setTimeout(() => inputRef.current?.focus(), 0);
  }, [overlay]);

  useEffect(() => {
    setSelected(0);
  }, [query]);

  if (overlay !== "palette") return null;

  const run = (command: Command) => {
    command.run();
    setOverlay(null);
  };

  return (
    <div className="palette-backdrop" onMouseDown={() => setOverlay(null)}>
      <div className="palette" onMouseDown={(event) => event.stopPropagation()} role="dialog" aria-label={t("palette.title")}>
        <div className="palette-head">
          <span className="palette-prefix">&gt;</span>
          <input
            ref={inputRef}
            className="palette-input"
            value={query}
            placeholder={t("palette.placeholder")}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "ArrowDown") {
                event.preventDefault();
                setSelected((value) => Math.min(visible.length - 1, value + 1));
              } else if (event.key === "ArrowUp") {
                event.preventDefault();
                setSelected((value) => Math.max(0, value - 1));
              } else if (event.key === "Enter") {
                event.preventDefault();
                const command = visible[selected];
                if (command) run(command);
              }
            }}
          />
        </div>
        <div className="palette-list">
          {visible.length === 0 ? (
            <div className="palette-empty">{t("palette.empty")}</div>
          ) : (
            visible.map((command, index) => (
              <button
                type="button"
                key={command.id}
                className={`palette-item${index === selected ? " active" : ""}`}
                onMouseEnter={() => setSelected(index)}
                onClick={() => run(command)}
              >
                <span className="palette-group">{command.group}</span>
                <span>{command.label}</span>
              </button>
            ))
          )}
        </div>
        <div className="palette-foot">{t("palette.hint")}</div>
      </div>
    </div>
  );
}
