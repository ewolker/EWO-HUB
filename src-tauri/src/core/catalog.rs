//! Trust catalog index: schema, validation and integrity checks.
//!
//! The index is a static file in the repository root (`catalog/index.json`).
//! The core only parses and verifies it - downloading belongs to the next
//! stage, where the network layer appears.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::plugin::permissions;

/// Schema version of the catalog index.
pub const INDEX_VERSION: u32 = 1;

const HEX_DIGITS: &[u8; 16] = b"0123456789abcdef";

/// One module entry of the trust catalog.
///
/// The index file keeps the field names of the catalog format as they are:
/// `asset_url` and `generated_at` are snake_case on purpose.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogEntry {
    /// Module identifier, the same as in `manifest.json`.
    pub id: String,
    /// Human readable module name.
    pub name: String,
    /// `owner/repo` the module is published from.
    pub repo: String,
    /// Version of the published package.
    pub version: String,
    /// Version of the core API the package was built against.
    pub api: String,
    /// Download URL of the `.ehub` package.
    pub asset_url: String,
    /// SHA-256 of the package: exactly 64 hex characters.
    pub sha256: String,
    /// Permissions the module requests.
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Free form note about the state of the entry.
    #[serde(default)]
    pub notes: String,
}

/// The catalog index file.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IndexFile {
    /// Schema version of the index.
    pub version: u32,
    /// ISO-8601 timestamp of the last generation.
    #[serde(default)]
    pub generated_at: String,
    /// Entries of the index.
    #[serde(default)]
    pub entries: Vec<CatalogEntry>,
}

/// Parses and validates a catalog index document.
///
/// Every problem is collected, so a broken entry is reported as a whole
/// instead of one field at a time. The index is either accepted or not read
/// at all: a half trusted catalog is worse than no catalog.
pub fn parse_index(raw: &str) -> Result<IndexFile, Vec<String>> {
    let mut issues: Vec<String> = Vec::new();

    let index: IndexFile = match serde_json::from_str(raw) {
        Ok(index) => index,
        Err(err) => {
            return Err(vec![format!("catalog index is not valid JSON: {err}")]);
        }
    };

    if index.version != INDEX_VERSION {
        issues.push(format!(
            "index version '{}' is not supported (expected {})",
            index.version, INDEX_VERSION
        ));
    }

    for entry in &index.entries {
        validate_entry(entry, &mut issues);
    }

    if issues.is_empty() {
        Ok(index)
    } else {
        Err(issues)
    }
}

/// Checks a single entry and appends every problem to `issues`.
fn validate_entry(entry: &CatalogEntry, issues: &mut Vec<String>) {
    let required = [
        ("id", entry.id.as_str()),
        ("name", entry.name.as_str()),
        ("repo", entry.repo.as_str()),
        ("version", entry.version.as_str()),
        ("api", entry.api.as_str()),
        ("asset_url", entry.asset_url.as_str()),
    ];
    for (field, value) in required {
        if value.trim().is_empty() {
            issues.push(format!(
                "entry '{}': field '{}' must not be empty",
                entry.id, field
            ));
        }
    }

    if !is_valid_sha256(&entry.sha256) {
        issues.push(format!(
            "entry '{}': sha256 must be 64 hex characters",
            entry.id
        ));
    }

    for permission in &entry.permissions {
        if !permissions::is_known(permission) {
            issues.push(format!(
                "entry '{}': permission '{}' is unknown to this core build",
                entry.id, permission
            ));
        }
    }
}

/// Whether the string is exactly 64 hexadecimal characters.
pub fn is_valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Compares the SHA-256 of a package with the digest from the catalog.
pub fn verify_sha256(bytes: &[u8], expected: &str) -> bool {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();

    let mut hex = String::with_capacity(64);
    for byte in digest.iter() {
        hex.push(HEX_DIGITS[(byte >> 4) as usize] as char);
        hex.push(HEX_DIGITS[(byte & 0x0f) as usize] as char);
    }
    hex.eq_ignore_ascii_case(expected.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_INDEX: &str = r#"{
        "version": 1,
        "generated_at": "2026-12-06T10:50:47Z",
        "entries": [
            {
                "id": "yandex.music",
                "name": "Yandex Music",
                "repo": "ewolker/EWO-HUB",
                "version": "0.2.5",
                "api": "1.0.0",
                "asset_url": "https://github.com/ewolker/EWO-HUB/releases/download/modules-v0.2.5/yandex.music-0.2.5.ehub",
                "sha256": "21acf9502ed2198b6de9292be6eb6e0c3749519e98cd5adc65fdeff7098a65f0",
                "permissions": ["state:read", "state:write", "music:yandex", "audio:play"],
                "notes": "draft"
            }
        ]
    }"#;

    #[test]
    fn valid_index_is_parsed() {
        let index = parse_index(VALID_INDEX).expect("valid index is accepted");
        assert_eq!(index.version, INDEX_VERSION);
        assert_eq!(index.generated_at, "2026-12-06T10:50:47Z");
        assert_eq!(index.entries.len(), 1);

        let entry = &index.entries[0];
        assert_eq!(entry.id, "yandex.music");
        assert_eq!(entry.version, "0.2.5");
        assert_eq!(entry.api, "1.0.0");
        assert_eq!(entry.permissions.len(), 4);
        assert_eq!(entry.notes, "draft");
    }

    #[test]
    fn broken_sha256_is_rejected() {
        let raw = VALID_INDEX.replace(
            "21acf9502ed2198b6de9292be6eb6e0c3749519e98cd5adc65fdeff7098a65f0",
            "21acf9502ed2198b6de9292be6eb6e0c3749519e98cd5adc65fdeff7098a65f",
        );
        let issues = parse_index(&raw).expect_err("a short digest is rejected");
        assert!(
            issues.iter().any(|issue| issue.contains("sha256")),
            "{issues:?}"
        );
    }

    #[test]
    fn unknown_permission_is_rejected() {
        let raw = VALID_INDEX.replace("\"music:yandex\"", "\"net:https\"");
        let issues = parse_index(&raw).expect_err("an unknown permission is rejected");
        assert!(
            issues.iter().any(|issue| issue.contains("net:https")),
            "{issues:?}"
        );
    }

    #[test]
    fn shipped_index_is_valid() {
        let raw = include_str!("../../../catalog/index.json");
        let index = parse_index(raw).expect("the shipped catalog index is valid");
        assert_eq!(index.version, INDEX_VERSION);
        assert!(!index.entries.is_empty(), "the index has entries");
    }

    #[test]
    fn empty_required_field_is_rejected() {
        let raw = VALID_INDEX.replace("\"api\": \"1.0.0\"", "\"api\": \"  \"");
        let issues = parse_index(&raw).expect_err("an empty api version is rejected");
        assert!(
            issues.iter().any(|issue| issue.contains("field 'api'")),
            "{issues:?}"
        );
    }

    #[test]
    fn unsupported_index_version_is_rejected() {
        let raw = VALID_INDEX.replace("\"version\": 1", "\"version\": 2");
        let issues = parse_index(&raw).expect_err("an unknown schema version is rejected");
        assert!(
            issues.iter().any(|issue| issue.contains("index version")),
            "{issues:?}"
        );
    }

    #[test]
    fn verify_sha256_tells_match_from_mismatch() {
        let package = b"abc";
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(verify_sha256(package, expected));
        assert!(verify_sha256(package, &expected.to_uppercase()));
        assert!(!verify_sha256(b"abd", expected));
        assert!(!verify_sha256(
            package,
            "0000000000000000000000000000000000000000000000000000000000000000"
        ));
    }

    #[test]
    fn sha256_of_empty_package_matches_the_known_vector() {
        assert!(verify_sha256(
            b"",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        ));
    }

    #[test]
    fn sha256_format_is_checked() {
        assert!(is_valid_sha256(
            "353a52a05b9f87d7d63a4480d5079faf94d791ed261abdb9f6eab1462e3192f9"
        ));
        assert!(!is_valid_sha256(
            "353a52a05b9f87d7d63a4480d5079faf94d791ed261abdb9f6eab1462e3192"
        ));
        assert!(!is_valid_sha256(
            "z53a52a05b9f87d7d63a4480d5079faf94d791ed261abdb9f6eab1462e3192f9"
        ));
    }
}
