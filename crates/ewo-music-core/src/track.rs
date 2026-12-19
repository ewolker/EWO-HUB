//! Stable identity of a composition inside one music source.
//!
//! A [`TrackKey`] is deliberately local to a source: the same Yandex track and
//! a local file are two different keys even when their identifiers happen to be
//! equal. Cross-service recording identity (ISRC, MusicBrainz, acoustic
//! fingerprints) is a separate future concern and must not be folded into this
//! type.
//!
//! A local file ID only has meaning on the device that indexed it. A sync
//! client must carry that device's identity separately from the track key.

use serde::{Deserialize, Serialize};

use super::source::SourceId;

/// Identity of a track inside one source.
///
/// `source` is the stable source identifier and `track_id` is the identifier
/// that source uses for the composition. Both fields are part of equality,
/// hashing and serialization.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackKey {
    source: String,
    track_id: String,
}

impl TrackKey {
    pub fn new(source: impl Into<String>, track_id: impl Into<String>) -> Self {
        Self {
            source: source.into(),
            track_id: track_id.into(),
        }
    }

    /// Stable source identifier, see [`SourceId`].
    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn track_id(&self) -> &str {
        &self.track_id
    }

    /// Parsed source identifier. `None` means the queue contains an invalid
    /// source string; operations must reject it instead of guessing.
    pub fn source_id(&self) -> Option<SourceId> {
        SourceId::parse(&self.source).ok()
    }

    pub fn is_source(&self, source: &str) -> bool {
        self.source == source
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_track_key_compares_source_and_identifier() {
        let first = TrackKey::new("yandex", "42");
        let same = TrackKey::new("yandex", "42");
        let other_id = TrackKey::new("yandex", "43");
        let other_source = TrackKey::new("local", "42");

        assert_eq!(first, same);
        assert_ne!(first, other_id);
        assert_ne!(first, other_source);
        assert_eq!(first.source(), "yandex");
        assert_eq!(first.track_id(), "42");
    }

    #[test]
    fn the_same_identifier_from_two_sources_is_not_one_composition() {
        let yandex = TrackKey::new("yandex", "same");
        let local = TrackKey::new("local", "same");

        assert_ne!(yandex, local);
        assert_ne!(yandex.source_id(), local.source_id());
        assert_eq!(
            yandex.source_id().map(|source| source.as_str().to_string()),
            Some("yandex".to_string())
        );
    }

    #[test]
    fn a_track_key_round_trips_through_json() {
        let key = TrackKey::new("yandex", "42");
        let raw = serde_json::to_value(&key).expect("serialize");
        assert_eq!(
            raw.get("source").and_then(|value| value.as_str()),
            Some("yandex")
        );
        assert_eq!(
            raw.get("trackId").and_then(|value| value.as_str()),
            Some("42")
        );

        let restored: TrackKey = serde_json::from_value(raw).expect("deserialize");
        assert_eq!(restored, key);
    }

    #[test]
    fn an_invalid_source_is_not_silently_parsed() {
        let key = TrackKey::new("Yandex Music", "42");
        assert!(key.source_id().is_none());
    }
}
