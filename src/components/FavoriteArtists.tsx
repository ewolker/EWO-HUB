import { useEffect, useState } from "react";

import { useI18n } from "../i18n";
import { hub } from "../lib/ipc";
import type { FavoriteArtist } from "../lib/types";
import { errorMessage, useHub } from "../state/app-state";
import { TrackMenu } from "./TrackRow";

export function FavoriteArtists() {
  const { t } = useI18n();
  const { navigate, notify, route } = useHub();
  const [artists, setArtists] = useState<FavoriteArtist[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    if (route.name !== "module") return;
    let active = true;
    setError(null);
    void hub.favoriteArtists().then((items) => {
      if (active) setArtists(items);
    }).catch((err) => {
      if (active) setError(errorMessage(err));
    });
    return () => { active = false; };
  }, [route.name]);

  const remove = async (artist: FavoriteArtist) => {
    setBusy(true);
    try {
      setArtists(await hub.setFavoriteArtist(artist, false));
    } catch (err) {
      notify(errorMessage(err), undefined, "error");
    } finally {
      setBusy(false);
    }
  };

  if (error) return <p className="ui-empty tone-err" role="alert">{error}</p>;
  if (artists === null) return <p className="ui-empty" role="status">{t("collection.loading")}</p>;
  if (artists.length === 0) return <p className="ui-empty">{t("artist.favoritesEmpty")}</p>;

  return <div className="track-list">
    {artists.map((artist) => (
      <div className="ui-track" key={`${artist.key.source}:${artist.key.id}`}>
        <button className="ui-track-main" type="button" onClick={() => navigate({
          name: "artist", artist: artist.name,
          yandexId: artist.key.source === "yandex" ? artist.key.id : undefined,
          musicbrainzId: artist.key.source === "musicbrainz" ? artist.key.id : undefined,
          back: { name: "module", id: "yandex.music", section: "tab:library" },
          backLabel: "collection",
        })}>
          <span className="ui-track-title">{artist.name}</span>
          <span className="ui-track-note">{t(artist.key.source === "yandex" ? "collection.source.yandex" : "artist.musicbrainz")}</span>
        </button>
        <TrackMenu label={t("collection.actions")}>
          <button type="button" className="track-menu-item" disabled={busy} onClick={() => void remove(artist)}>
            {t("artist.unfavorite")}
          </button>
        </TrackMenu>
      </div>
    ))}
  </div>;
}
