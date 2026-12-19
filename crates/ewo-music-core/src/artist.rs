use serde::{Deserialize, Serialize};

/// A catalogue identity. A display name alone cannot identify an artist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "source", content = "id", rename_all = "lowercase")]
pub enum ArtistKey {
    Yandex(String),
    MusicBrainz(String),
}

impl ArtistKey {
    pub fn is_valid(&self) -> bool {
        match self {
            Self::Yandex(id) => {
                !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit())
            }
            Self::MusicBrainz(id) => {
                id.len() == 36
                    && id.bytes().enumerate().all(|(index, byte)| {
                        if matches!(index, 8 | 13 | 18 | 23) {
                            byte == b'-'
                        } else {
                            byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()
                        }
                    })
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FavoriteArtist {
    pub key: ArtistKey,
    pub name: String,
}
