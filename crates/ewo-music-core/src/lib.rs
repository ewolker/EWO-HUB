//! Platform-independent music identities shared by the host and future clients.

mod artist;
mod search;
mod source;
mod track;

pub use artist::{ArtistKey, FavoriteArtist};
pub use search::{
    is_edited_recording, matches_original_recording, original_title, split_credits,
    TrackSearchEdition,
};
pub use source::{
    SourceId, SourceIdError, DRIVEMUSIC_SOURCE, HITMOZ_SOURCE, LOCAL_SOURCE, YANDEX_SOURCE,
};
pub use track::TrackKey;
