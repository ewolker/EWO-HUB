use std::fmt;

use serde::{Deserialize, Serialize};

pub const YANDEX_SOURCE: &str = "yandex";
pub const LOCAL_SOURCE: &str = "local";
pub const HITMOZ_SOURCE: &str = "hitmoz";
pub const DRIVEMUSIC_SOURCE: &str = "drivemusic";

/// Stable identifier of a music source, independent of its display name.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(transparent)]
pub struct SourceId(String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceIdError {
    value: String,
}

impl SourceIdError {
    fn new(value: &str) -> Self {
        Self {
            value: value.to_owned(),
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
    /// A lower-case ASCII letter followed by letters, digits, `.`, `_` or `-`.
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
        Ok(Self(value.to_owned()))
    }

    pub fn yandex() -> Self {
        Self(YANDEX_SOURCE.to_owned())
    }

    pub fn local() -> Self {
        Self(LOCAL_SOURCE.to_owned())
    }

    pub fn hitmoz() -> Self {
        Self(HITMOZ_SOURCE.to_owned())
    }

    pub fn drivemusic() -> Self {
        Self(DRIVEMUSIC_SOURCE.to_owned())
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
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}
