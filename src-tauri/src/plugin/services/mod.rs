//! Privileged services exposed to sandboxed modules through host calls.

pub mod collection;
pub(crate) mod cursor;
mod genius;
pub mod hitmoz;
pub mod liked_order;
pub mod likes;
pub mod local;
pub mod local_music;
pub mod local_playlists;
pub mod local_query;
pub mod local_roots;
pub mod local_scan;
pub mod local_store;
pub(crate) mod lyrics_cache;
pub mod media;
pub mod music;
pub(crate) mod provider_meters;
pub mod secure_store;
pub mod source;
mod stream_cache;
pub mod track;
