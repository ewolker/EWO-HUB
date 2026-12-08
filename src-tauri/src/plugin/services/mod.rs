//! Privileged services exposed to sandboxed modules through host calls.

pub(crate) mod cursor;
mod genius;
pub mod media;
pub mod music;
pub(crate) mod provider_meters;
pub mod secure_store;
pub mod source;
mod stream_cache;
pub mod track;
