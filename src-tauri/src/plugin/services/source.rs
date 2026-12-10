//! Music source registry and capability descriptors.
//!
//! A source is a provider of playable tracks, not a UI module. The registry is
//! intentionally small: it maps a stable [`SourceId`] to a [`SourceDescriptor`]
//! and answers capability questions. The shared player only depends on
//! [`TrackKey`](super::track::TrackKey) and the stream resolver seam, so a new
//! source does not require changes in the player, queue or history code.

use std::collections::HashMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use super::music::ServiceError;

/// Identifier of the built-in Yandex Music source.
pub const YANDEX_SOURCE: &str = "yandex";

/// Identifier of the local file source owned by the host.
pub const LOCAL_SOURCE: &str = "local";

/// Identifier of the HitMoz catalogue of whole recordings.
pub const HITMOZ_SOURCE: &str = "hitmoz";

/// Stable identifier of a music source.
///
/// Identifiers are lower-case technical strings, never display names: renaming
/// a provider in the interface must not invalidate stored queues or history.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct SourceId(String);

/// Why a string cannot be used as a source identifier.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceIdError {
    value: String,
}

impl SourceIdError {
    fn new(value: &str) -> Self {
        Self {
            value: value.to_string(),
        }
    }
}

impl fmt::Display for SourceIdError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "invalid source identifier '{}'", self.value)
    }
}

impl std::error::Error for SourceIdError {}

impl SourceId {
    /// Parses and validates a stable source identifier.
    ///
    /// The format is the same small ASCII subset used by module identifiers:
    /// a lower-case letter followed by lower-case letters, digits, `.`, `_` or
    /// `-`. Display names are rejected on purpose.
    pub fn parse(value: &str) -> Result<Self, SourceIdError> {
        let mut chars = value.chars();
        let Some(first) = chars.next() else {
            return Err(SourceIdError::new(value));
        };
        if !first.is_ascii_lowercase() || value.len() > 64 {
            return Err(SourceIdError::new(value));
        }
        if !chars.all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || matches!(character, '.' | '_' | '-')
        }) {
            return Err(SourceIdError::new(value));
        }
        Ok(Self(value.to_string()))
    }

    /// The built-in Yandex Music source.
    pub fn yandex() -> Self {
        Self(YANDEX_SOURCE.to_string())
    }

    /// The local file source. Its catalogue lives on this machine, so it has
    /// no account operations.
    pub fn local() -> Self {
        Self(LOCAL_SOURCE.to_string())
    }

    /// The HitMoz catalogue. It is a public site without an account.
    pub fn hitmoz() -> Self {
        Self(HITMOZ_SOURCE.to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn is_yandex(&self) -> bool {
        self.0 == YANDEX_SOURCE
    }
}

impl fmt::Display for SourceId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SourceId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = String::deserialize(deserializer)?;
        SourceId::parse(&raw).map_err(serde::de::Error::custom)
    }
}

/// One optional operation a source may implement.
///
/// The player only requires [`SourceCapability::Stream`]. Search, collection
/// and radio stay source-specific: a local library is not forced to pretend it
/// has a cloud search.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SourceCapability {
    Stream = 0,
    Metadata = 1,
    Search = 2,
    Collection = 3,
    Likes = 4,
    Radio = 5,
    Download = 6,
}

impl SourceCapability {
    pub const ALL: [Self; 7] = [
        Self::Stream,
        Self::Metadata,
        Self::Search,
        Self::Collection,
        Self::Likes,
        Self::Radio,
        Self::Download,
    ];

    pub const fn bit(self) -> u16 {
        1 << (self as u16)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Stream => "stream",
            Self::Metadata => "metadata",
            Self::Search => "search",
            Self::Collection => "collection",
            Self::Likes => "likes",
            Self::Radio => "radio",
            Self::Download => "download",
        }
    }
}

/// Compact set of operations supported by a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SourceCapabilities(u16);

impl SourceCapabilities {
    pub const fn none() -> Self {
        Self(0)
    }

    pub const fn all() -> Self {
        Self((1 << SourceCapability::ALL.len()) - 1)
    }

    pub const fn with(self, capability: SourceCapability) -> Self {
        Self(self.0 | capability.bit())
    }

    pub const fn supports(self, capability: SourceCapability) -> bool {
        self.0 & capability.bit() != 0
    }

    pub const fn bits(self) -> u16 {
        self.0
    }
}

/// Static description of a registered source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceDescriptor {
    pub id: SourceId,
    pub name: String,
    pub capabilities: SourceCapabilities,
}

impl SourceDescriptor {
    pub fn new(id: SourceId, name: impl Into<String>, capabilities: SourceCapabilities) -> Self {
        Self {
            id,
            name: name.into(),
            capabilities,
        }
    }

    /// The first fully implemented source.
    ///
    /// The account has no download operation, so the capability is listed
    /// instead of taking every bit of the set.
    pub fn yandex() -> Self {
        Self::new(
            SourceId::yandex(),
            "Yandex Music",
            SourceCapabilities::none()
                .with(SourceCapability::Stream)
                .with(SourceCapability::Metadata)
                .with(SourceCapability::Search)
                .with(SourceCapability::Collection)
                .with(SourceCapability::Likes)
                .with(SourceCapability::Radio),
        )
    }

    /// The HitMoz catalogue: search, metadata and whole recordings.
    ///
    /// The site has no account, so it has no likes, no playlists and no
    /// radio. It does publish the files themselves, so the download is a
    /// separate capability.
    pub fn hitmoz() -> Self {
        Self::new(
            SourceId::hitmoz(),
            "HitMoz",
            SourceCapabilities::none()
                .with(SourceCapability::Stream)
                .with(SourceCapability::Metadata)
                .with(SourceCapability::Search)
                .with(SourceCapability::Download),
        )
    }

    /// Files chosen by the user. The host exposes metadata and a playable
    /// stream; search, likes and radio have no local meaning.
    pub fn local() -> Self {
        Self::new(
            SourceId::local(),
            "Local files",
            SourceCapabilities::none()
                .with(SourceCapability::Stream)
                .with(SourceCapability::Metadata),
        )
    }

    pub const fn supports(&self, capability: SourceCapability) -> bool {
        self.capabilities.supports(capability)
    }
}

/// The registry rejected a descriptor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceRegistryError {
    Duplicate(SourceId),
}

impl fmt::Display for SourceRegistryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Duplicate(id) => write!(formatter, "source '{id}' is already registered"),
        }
    }
}

impl std::error::Error for SourceRegistryError {}

/// Small immutable-after-build registry of music sources.
///
/// Registration is explicit: the host builds the registry during startup and
/// does not discover sources dynamically from module manifests. This keeps
/// module installation independent from playback and avoids a second plugin
/// manager.
#[derive(Debug, Default)]
pub struct SourceRegistry {
    descriptors: HashMap<SourceId, SourceDescriptor>,
}

impl SourceRegistry {
    pub fn new() -> Self {
        Self {
            descriptors: HashMap::new(),
        }
    }

    /// Registry used by the production host: Yandex Music is the first fully
    /// implemented source.
    pub fn with_yandex() -> Self {
        let mut registry = Self::new();
        registry
            .descriptors
            .insert(SourceId::yandex(), SourceDescriptor::yandex());
        registry
    }

    /// Production registry: the cloud account plus the files owned by this
    /// machine. Both are registered during startup, before any playback.
    pub fn with_builtins() -> Self {
        let mut registry = Self::with_yandex();
        registry
            .descriptors
            .insert(SourceId::local(), SourceDescriptor::local());
        registry
            .descriptors
            .insert(SourceId::hitmoz(), SourceDescriptor::hitmoz());
        registry
    }

    /// Adds a source. A second registration of the same identifier is a
    /// programming error, not a silent replacement.
    pub fn register(&mut self, descriptor: SourceDescriptor) -> Result<(), SourceRegistryError> {
        if self.descriptors.contains_key(&descriptor.id) {
            return Err(SourceRegistryError::Duplicate(descriptor.id));
        }
        self.descriptors.insert(descriptor.id.clone(), descriptor);
        Ok(())
    }

    pub fn get(&self, id: &SourceId) -> Option<&SourceDescriptor> {
        self.descriptors.get(id)
    }

    pub fn get_by_str(&self, source: &str) -> Option<&SourceDescriptor> {
        let id = SourceId::parse(source).ok()?;
        self.get(&id)
    }

    /// Returns the descriptor or an `unsupported` error. An unknown source is
    /// never replaced with Yandex.
    pub fn require(&self, source: &str) -> Result<&SourceDescriptor, ServiceError> {
        self.get_by_str(source)
            .ok_or_else(|| ServiceError::unsupported(format!("unknown track source '{source}'")))
    }

    /// Checks that the source exists and implements one operation.
    pub fn require_capability(
        &self,
        source: &str,
        capability: SourceCapability,
    ) -> Result<&SourceDescriptor, ServiceError> {
        let descriptor = self.require(source)?;
        if !descriptor.supports(capability) {
            return Err(ServiceError::unsupported(format!(
                "source '{source}' does not support {}",
                capability.as_str()
            )));
        }
        Ok(descriptor)
    }

    pub fn descriptors(&self) -> impl Iterator<Item = &SourceDescriptor> {
        self.descriptors.values()
    }

    pub fn len(&self) -> usize {
        self.descriptors.len()
    }

    pub fn is_empty(&self) -> bool {
        self.descriptors.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local() -> SourceDescriptor {
        SourceDescriptor::new(
            SourceId::parse("local").expect("valid local source"),
            "Local files",
            SourceCapabilities::none()
                .with(SourceCapability::Stream)
                .with(SourceCapability::Metadata),
        )
    }

    #[test]
    fn yandex_is_registered_with_its_capabilities() {
        let registry = SourceRegistry::with_yandex();
        let descriptor = registry
            .get(&SourceId::yandex())
            .expect("yandex is registered");

        assert_eq!(descriptor.name, "Yandex Music");
        for capability in [
            SourceCapability::Stream,
            SourceCapability::Metadata,
            SourceCapability::Search,
            SourceCapability::Collection,
            SourceCapability::Likes,
            SourceCapability::Radio,
        ] {
            assert!(
                descriptor.supports(capability),
                "Yandex must support {}",
                capability.as_str()
            );
        }
        // The link of a track belongs to the session of the player, so the
        // account has no download operation.
        assert!(!descriptor.supports(SourceCapability::Download));
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn local_is_registered_with_stream_and_metadata_only() {
        let registry = SourceRegistry::with_builtins();
        let descriptor = registry
            .get(&SourceId::local())
            .expect("local is registered");

        assert_eq!(registry.len(), 3);
        assert_eq!(descriptor.name, "Local files");
        assert!(descriptor.supports(SourceCapability::Stream));
        assert!(descriptor.supports(SourceCapability::Metadata));
        assert!(!descriptor.supports(SourceCapability::Search));
        assert!(!descriptor.supports(SourceCapability::Likes));
        assert!(!descriptor.supports(SourceCapability::Radio));
    }

    #[test]
    fn hitmoz_is_registered_with_search_and_download_only() {
        let registry = SourceRegistry::with_builtins();
        let descriptor = registry
            .get(&SourceId::hitmoz())
            .expect("hitmoz is registered");

        assert_eq!(descriptor.name, "HitMoz");
        assert!(descriptor.supports(SourceCapability::Stream));
        assert!(descriptor.supports(SourceCapability::Metadata));
        assert!(descriptor.supports(SourceCapability::Search));
        assert!(descriptor.supports(SourceCapability::Download));
        // The catalogue has no account, so it has no likes, no playlists and
        // no radio.
        assert!(!descriptor.supports(SourceCapability::Likes));
        assert!(!descriptor.supports(SourceCapability::Collection));
        assert!(!descriptor.supports(SourceCapability::Radio));
    }

    #[test]
    fn a_source_can_be_read_by_id_and_by_str() {
        let registry = SourceRegistry::with_yandex();
        let id = SourceId::parse("yandex").expect("valid");

        assert_eq!(
            registry.get(&id).map(|descriptor| descriptor.name.as_str()),
            Some("Yandex Music")
        );
        assert!(registry.get_by_str("yandex").is_some());
        assert!(registry.get_by_str("missing").is_none());
    }

    #[test]
    fn duplicate_registration_is_rejected() {
        let mut registry = SourceRegistry::with_yandex();
        let repeated = SourceDescriptor::yandex();

        let error = registry.register(repeated).expect_err("duplicate");
        assert_eq!(error, SourceRegistryError::Duplicate(SourceId::yandex()));
        assert_eq!(registry.len(), 1);
    }

    #[test]
    fn an_unknown_source_is_unsupported() {
        let registry = SourceRegistry::with_yandex();
        let error = registry.require("missing").expect_err("unknown source");

        assert_eq!(error.code, "unsupported");
        assert!(error.message.contains("missing"));
    }

    #[test]
    fn an_invalid_source_identifier_is_unsupported() {
        let registry = SourceRegistry::with_yandex();
        let error = registry
            .require("Yandex Music")
            .expect_err("display names are not identifiers");

        assert_eq!(error.code, "unsupported");
    }

    #[test]
    fn capabilities_are_checked_per_source() {
        let mut registry = SourceRegistry::with_yandex();
        registry.register(local()).expect("local source");

        assert!(registry
            .require_capability("local", SourceCapability::Stream)
            .is_ok());
        let error = registry
            .require_capability("local", SourceCapability::Search)
            .expect_err("local has no cloud search");
        assert_eq!(error.code, "unsupported");
        assert!(error.message.contains("search"));
    }

    #[test]
    fn capability_flags_are_independent() {
        let capabilities = SourceCapabilities::none()
            .with(SourceCapability::Stream)
            .with(SourceCapability::Likes);

        assert!(capabilities.supports(SourceCapability::Stream));
        assert!(capabilities.supports(SourceCapability::Likes));
        assert!(!capabilities.supports(SourceCapability::Metadata));
        assert!(!capabilities.supports(SourceCapability::Search));
    }

    #[test]
    fn source_identifiers_are_stable_and_validated() {
        for valid in ["yandex", "local", "my.source_2", "x"] {
            assert!(SourceId::parse(valid).is_ok(), "{valid} must be valid");
        }
        for invalid in ["", "Yandex", "yandex music", "1yandex", "яндекс"] {
            assert!(
                SourceId::parse(invalid).is_err(),
                "{invalid} must be rejected"
            );
        }
    }

    #[test]
    fn a_source_id_round_trips_as_a_plain_string() {
        let id = SourceId::parse("yandex").expect("valid");
        let raw = serde_json::to_value(&id).expect("serialize");
        assert_eq!(raw, serde_json::json!("yandex"));

        let restored: SourceId = serde_json::from_value(raw).expect("deserialize");
        assert_eq!(restored, id);
        assert!(serde_json::from_value::<SourceId>(serde_json::json!("Bad Source")).is_err());
    }
}
