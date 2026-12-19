use std::fs::File;
use std::io::Seek;

use lofty::config::WriteOptions;
use lofty::prelude::{Accessor, ItemKey, TagExt, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::Tag;

use super::local::TrackMetadata;
use super::music::ServiceError;

pub fn write_tags(file: &mut File, edited: &TrackMetadata) -> Result<(), ServiceError> {
    let tag_error = |err: lofty::error::LoftyError| {
        ServiceError::new("io", format!("cannot export track tags: {err}"))
    };
    file.rewind()
        .map_err(|err| ServiceError::new("io", err.to_string()))?;
    let tagged = Probe::new(&mut *file)
        .guess_file_type()
        .map_err(|err| ServiceError::new("io", err.to_string()))?
        .read()
        .map_err(tag_error)?;
    let mut tag = tagged
        .primary_tag()
        .or_else(|| tagged.first_tag())
        .cloned()
        .unwrap_or_else(|| Tag::new(tagged.primary_tag_type()));
    if let Some(value) = &edited.title {
        tag.set_title(value.clone());
    }
    if let Some(value) = &edited.artist {
        tag.set_artist(value.clone());
    }
    if let Some(value) = &edited.album {
        tag.set_album(value.clone());
    }
    if let Some(value) = &edited.album_artist {
        tag.insert_text(ItemKey::AlbumArtist, value.clone());
    }
    if let Some(value) = edited.track_number {
        tag.set_track(value);
    }
    if let Some(value) = edited.year {
        tag.set_year(value);
    }
    if let Some(value) = &edited.genre {
        tag.set_genre(value.clone());
    }
    file.rewind()
        .map_err(|err| ServiceError::new("io", err.to_string()))?;
    tag.save_to(file, WriteOptions::default())
        .map_err(tag_error)
}
