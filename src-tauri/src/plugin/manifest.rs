use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::plugin::permissions;

/// Descriptor of a module package.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    /// Version of the core API the module was built against.
    pub api_version: String,
    /// Execution model. Only `wasm` is implemented in this build.
    #[serde(default = "default_runtime")]
    pub runtime: String,
    /// Path of the WASM entry point, relative to the module directory.
    pub entry: String,
    #[serde(default)]
    pub icon: Option<String>,
    /// Permissions the module requests.
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Optional capabilities such as `realtime`.
    #[serde(default)]
    pub capabilities: Vec<String>,
}

fn default_runtime() -> String {
    "wasm".to_string()
}

impl Manifest {
    /// Parses and validates a manifest document.
    pub fn parse(raw: &Value) -> Result<Self, Vec<String>> {
        let mut issues: Vec<String> = Vec::new();

        let manifest: Manifest = match serde_json::from_value(raw.clone()) {
            Ok(manifest) => manifest,
            Err(err) => {
                return Err(vec![format!(
                    "manifest is not a valid module descriptor: {err}"
                )]);
            }
        };

        if !is_valid_id(&manifest.id) {
            issues.push(format!(
                "id '{}' must match [a-z][a-z0-9._-]{{1,63}}",
                manifest.id
            ));
        }
        if manifest.name.trim().is_empty() {
            issues.push("name must not be empty".to_string());
        }
        if semver::Version::parse(&manifest.version).is_err() {
            issues.push(format!(
                "version '{}' is not a semantic version",
                manifest.version
            ));
        }
        if semver::Version::parse(&manifest.api_version).is_err() {
            issues.push(format!(
                "apiVersion '{}' is not a semantic version",
                manifest.api_version
            ));
        }
        if manifest.runtime != "wasm" {
            issues.push(format!(
                "runtime '{}' is not supported by this core build (expected 'wasm')",
                manifest.runtime
            ));
        }
        if !manifest.entry.ends_with(".wasm") {
            issues.push(format!(
                "entry '{}' must point to a .wasm file",
                manifest.entry
            ));
        }
        if manifest.entry.contains("..") || manifest.entry.starts_with('/') {
            issues.push("entry must stay inside the module directory".to_string());
        }
        for permission in &manifest.permissions {
            if !permissions::is_known(permission) {
                issues.push(format!(
                    "permission '{}' is unknown to this core build",
                    permission
                ));
            }
        }
        for capability in &manifest.capabilities {
            if capability != permissions::CAPABILITY_REALTIME {
                issues.push(format!(
                    "capability '{}' is unknown to this core build",
                    capability
                ));
            }
        }

        if issues.is_empty() {
            Ok(manifest)
        } else {
            Err(issues)
        }
    }

    /// Major version of the core API this module targets.
    pub fn api_major(&self) -> u64 {
        semver::Version::parse(&self.api_version)
            .map(|version| version.major)
            .unwrap_or(0)
    }

    /// Whether the module can run on this core build.
    pub fn is_compatible(&self) -> bool {
        let core_major = semver::Version::parse(crate::plugin::api::CORE_API_VERSION)
            .map(|version| version.major)
            .unwrap_or(1);
        self.api_major() == core_major
    }
}

/// Validates a module identifier.
pub fn is_valid_id(id: &str) -> bool {
    if id.len() < 2 || id.len() > 64 {
        return false;
    }
    let mut chars = id.chars();
    let first = chars.next().unwrap();
    if !first.is_ascii_lowercase() {
        return false;
    }
    id.chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_' || c == '-')
}

/// Reads `manifest.json` from a module directory.
pub fn read_from_dir(dir: &Path) -> Result<Manifest, Vec<String>> {
    let path = dir.join("manifest.json");
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) => return Err(vec![format!("cannot read {}: {err}", path.display())]),
    };
    let value: Value = match serde_json::from_str(&raw) {
        Ok(value) => value,
        Err(err) => return Err(vec![format!("{} is not valid JSON: {err}", path.display())]),
    };
    Manifest::parse(&value)
}
