use std::path::PathBuf;
use std::sync::Mutex;

use ewo_music_core::FavoriteArtist;

use crate::core::error::{AppError, AppResult};

use super::local_store;

const MAX_ARTISTS: usize = 1_000;

pub struct FavoriteArtists {
    path: PathBuf,
    artists: Mutex<Vec<FavoriteArtist>>,
}

impl FavoriteArtists {
    pub fn open(path: PathBuf) -> AppResult<Self> {
        let artists = local_store::load(&path)
            .map_err(AppError::Config)?
            .unwrap_or_default();
        Ok(Self {
            path,
            artists: Mutex::new(artists),
        })
    }

    pub fn list(&self) -> Vec<FavoriteArtist> {
        self.artists
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .clone()
    }

    pub fn set(
        &self,
        mut artist: FavoriteArtist,
        favorite: bool,
    ) -> AppResult<Vec<FavoriteArtist>> {
        artist.name = artist.name.trim().to_owned();
        if !artist.key.is_valid() || artist.name.is_empty() || artist.name.len() > 512 {
            return Err(AppError::Config("invalid favorite artist".into()));
        }
        let mut current = self.artists.lock().unwrap_or_else(|err| err.into_inner());
        let mut next = current.clone();
        next.retain(|item| item.key != artist.key);
        if favorite {
            if next.len() >= MAX_ARTISTS {
                return Err(AppError::Config("favorite artist limit reached".into()));
            }
            next.insert(0, artist);
        }
        if *current != next {
            local_store::save(&self.path, &next, "favorite artists")
                .map_err(|err| AppError::Config(err.message))?;
            *current = next;
        }
        Ok(current.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ewo_music_core::ArtistKey;

    #[test]
    fn favorites_persist_and_are_removed_by_catalogue_identity() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("timestamp")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("ewo-favorite-artists-{stamp}.json"));
        let store = FavoriteArtists::open(path.clone()).expect("store");
        let first = FavoriteArtist {
            key: ArtistKey::Yandex("1".into()),
            name: "Same name".into(),
        };
        let second = FavoriteArtist {
            key: ArtistKey::Yandex("2".into()),
            name: first.name.clone(),
        };
        store.set(first.clone(), true).expect("first");
        store.set(second.clone(), true).expect("second");
        drop(store);
        let store = FavoriteArtists::open(path.clone()).expect("reopen");
        assert_eq!(store.list(), vec![second.clone(), first.clone()]);
        assert_eq!(store.set(first, false).expect("remove"), vec![second]);
        std::fs::remove_file(path).expect("remove test file");
    }
}
