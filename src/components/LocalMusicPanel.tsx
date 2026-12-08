import { useCallback, useEffect, useState } from "react";

import { useI18n } from "../i18n";
import { hub } from "../lib/ipc";
import type { LocalImportReport, LocalTrack } from "../lib/types";
import { errorMessage, useHub } from "../state/app-state";
import { Icon } from "./Icon";

function formatDuration(ms?: number | null): string {
  if (typeof ms !== "number" || !Number.isFinite(ms) || ms <= 0) return "--:--";
  const total = Math.round(ms / 1000);
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const seconds = total % 60;
  const pad = (value: number) => String(value).padStart(2, "0");
  return hours > 0 ? `${hours}:${pad(minutes)}:${pad(seconds)}` : `${minutes}:${pad(seconds)}`;
}

function reportIsVisible(report: LocalImportReport): boolean {
  return report.imported > 0 || report.duplicates > 0 || report.failed.length > 0;
}

/**
 * Shell panel of the local file source.
 *
 * It is rendered next to the music module but is not part of it: the module
 * stays in its sandbox and never receives a file path. The native picker, the
 * library list and the opaque cover URLs are host features.
 */
export function LocalMusicPanel() {
  const { t } = useI18n();
  const { media, notify } = useHub();
  const [tracks, setTracks] = useState<LocalTrack[]>([]);
  const [loading, setLoading] = useState(true);
  const [adding, setAdding] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [report, setReport] = useState<LocalImportReport | null>(null);

  useEffect(() => {
    let cancelled = false;
    void hub
      .localTracks()
      .then((next) => {
        if (!cancelled) setTracks(next);
      })
      .catch((err) => {
        if (!cancelled) notify(errorMessage(err));
      })
      .finally(() => {
        if (!cancelled) setLoading(false);
      });
    return () => {
      cancelled = true;
    };
  }, [notify]);

  const addTracks = useCallback(async () => {
    setAdding(true);
    try {
      const result = await hub.importLocalTracks();
      setTracks(result.tracks);
      if (!result.report.canceled && reportIsVisible(result.report)) {
        setReport(result.report);
      }
    } catch (err) {
      notify(errorMessage(err));
    } finally {
      setAdding(false);
    }
  }, [notify]);

  const play = useCallback(
    async (track: LocalTrack) => {
      setBusy(track.id);
      try {
        await hub.playLocalTrack(track.id);
      } catch (err) {
        notify(errorMessage(err));
      } finally {
        setBusy(null);
      }
    },
    [notify],
  );

  const queue = useCallback(
    async (track: LocalTrack) => {
      setBusy(track.id);
      try {
        await hub.queueLocalTrack(track.id);
      } catch (err) {
        notify(errorMessage(err));
      } finally {
        setBusy(null);
      }
    },
    [notify],
  );

  const remove = useCallback(
    async (track: LocalTrack) => {
      setBusy(track.id);
      try {
        setTracks(await hub.removeLocalTrack(track.id));
      } catch (err) {
        notify(errorMessage(err));
      } finally {
        setBusy(null);
      }
    },
    [notify],
  );

  const playingId =
    media?.track?.source === "local" && media.playing ? media.track.id : null;

  return (
    <section className="panel local-panel">
      <header className="panel-head">
        <span className="panel-title">{t("local.title")}</span>
        <span className="panel-note">{t("local.count", { count: tracks.length })}</span>
        <button
          type="button"
          className="btn btn-sm btn-accent"
          onClick={() => void addTracks()}
          disabled={adding}
        >
          {adding ? t("local.adding") : t("local.add")}
        </button>
      </header>
      <div className="panel-body">
        {report ? (
          <div className="local-report">
            {report.imported > 0 ? (
              <span className="tone-ok">{t("local.imported", { count: report.imported })}</span>
            ) : null}
            {report.duplicates > 0 ? (
              <span className="faint">
                {t("local.duplicates", { count: report.duplicates })}
              </span>
            ) : null}
            {report.failed.length > 0 ? (
              <span className="tone-warn">{t("local.failed", { count: report.failed.length })}</span>
            ) : null}
            {report.failed.map((failure) => (
              <div className="local-failure mono-sm faint" key={`${failure.name}-${failure.message}`}>
                {t("local.failure", { name: failure.name, message: failure.message })}
              </div>
            ))}
          </div>
        ) : null}

        {loading ? (
          <div className="ui-empty">{t("local.loading")}</div>
        ) : tracks.length === 0 ? (
          <div className="ui-empty">{t("local.empty")}</div>
        ) : (
          <div className="local-list">
            {tracks.map((track) => {
              const unavailable = !track.available;
              const active = playingId === track.id;
              const details = [
                track.artist || t("player.unknownArtist"),
                track.album,
                track.year ? String(track.year) : null,
              ]
                .filter(Boolean)
                .join(" · ");
              return (
                <div
                  key={track.id}
                  className={`local-row${active ? " local-row-active" : ""}${
                    unavailable ? " local-row-unavailable" : ""
                  }`}
                >
                  <div className="local-cover">
                    <span>[~]</span>
                    {track.coverUrl ? (
                      <img
                        src={track.coverUrl}
                        alt={t("local.coverAlt", { title: track.title })}
                        loading="lazy"
                        draggable={false}
                        onError={(event) => event.currentTarget.remove()}
                      />
                    ) : null}
                  </div>
                  <div className="local-meta">
                    <div className="local-title" title={track.title}>
                      {track.title}
                    </div>
                    <div className="local-sub" title={details}>
                      {details}
                    </div>
                  </div>
                  {unavailable ? (
                    <span
                      className="local-status badge badge-warn"
                      title={t("local.unavailableHint")}
                    >
                      {t("local.unavailable")}
                    </span>
                  ) : (
                    <span className="local-time">{formatDuration(track.durationMs)}</span>
                  )}
                  <div className="local-actions">
                    <button
                      type="button"
                      className="btn btn-sm btn-icon"
                      onClick={() => void play(track)}
                      disabled={unavailable || busy !== null}
                      data-tip={t("local.play")}
                      aria-label={t("local.play")}
                    >
                      <Icon name="play" />
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm btn-icon"
                      onClick={() => void queue(track)}
                      disabled={unavailable || busy !== null}
                      data-tip={t("local.queue")}
                      aria-label={t("local.queue")}
                    >
                      <Icon name="queue" />
                    </button>
                    <button
                      type="button"
                      className="btn btn-sm btn-icon btn-danger"
                      onClick={() => void remove(track)}
                      disabled={busy !== null}
                      data-tip={t("local.removeHint")}
                      aria-label={t("local.remove")}
                    >
                      <Icon name="close" />
                    </button>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </div>
    </section>
  );
}
