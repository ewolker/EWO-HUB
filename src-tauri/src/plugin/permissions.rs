use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::plugin::api::PermissionState;

/// Writing into the application log - always available.
pub const LOG_WRITE: &str = "log:write";
/// Reading the module's own key/value state.
pub const STATE_READ: &str = "state:read";
/// Writing into the module's own key/value state.
pub const STATE_WRITE: &str = "state:write";
/// Publishing events onto the core event bus.
pub const EMIT_EVENTS: &str = "events:emit";
/// Reading host metrics (memory, uptime, module counters).
pub const HOST_METRICS: &str = "host:metrics";
/// Access to the Yandex Music account and catalog.
pub const MUSIC_YANDEX: &str = "music:yandex";
/// Playing audio through the host player.
pub const AUDIO_PLAY: &str = "audio:play";
/// Capability that enables the core driven tick loop for a module.
pub const CAPABILITY_REALTIME: &str = "realtime";

/// Description of a permission known to this core build.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionSpec {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub risk: &'static str,
    pub auto_grant: bool,
}

/// Every permission the host is able to enforce.
pub const KNOWN: &[PermissionSpec] = &[
    PermissionSpec {
        name: LOG_WRITE,
        title: "Write to application log",
        description: "Lets the module write entries into the shared EWO HUB log.",
        risk: "low",
        auto_grant: true,
    },
    PermissionSpec {
        name: STATE_READ,
        title: "Read module state",
        description: "Lets the module read the key/value state it owns.",
        risk: "low",
        auto_grant: true,
    },
    PermissionSpec {
        name: STATE_WRITE,
        title: "Write module state",
        description: "Lets the module persist its own key/value state between sessions.",
        risk: "low",
        auto_grant: true,
    },
    PermissionSpec {
        name: EMIT_EVENTS,
        title: "Emit application events",
        description: "Lets the module publish events onto the core bus visible to other modules.",
        risk: "medium",
        auto_grant: false,
    },
    PermissionSpec {
        name: HOST_METRICS,
        title: "Read host metrics",
        description: "Lets the module read memory, uptime and module counters of the host process.",
        risk: "medium",
        auto_grant: false,
    },
    PermissionSpec {
        name: MUSIC_YANDEX,
        title: "Connect to Yandex Music",
        description: "Lets the module use the configured Yandex Music account: catalog, search, likes and starting playback. The account token is stored with Windows DPAPI, never shared with other modules and never handed to the module.",
        risk: "high",
        auto_grant: false,
    },
    PermissionSpec {
        name: AUDIO_PLAY,
        title: "Play audio",
        description: "Lets the module start and control the shared EWO HUB audio player. Only one player exists, so playback continues while other modules are open.",
        risk: "medium",
        auto_grant: false,
    },
];

pub fn spec(name: &str) -> Option<&'static PermissionSpec> {
    KNOWN.iter().find(|spec| spec.name == name)
}

pub fn is_known(name: &str) -> bool {
    spec(name).is_some()
}

/// Ordered set of granted permissions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PermissionSet {
    inner: BTreeSet<String>,
}

impl PermissionSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn contains(&self, name: &str) -> bool {
        self.inner.contains(name)
    }

    pub fn insert(&mut self, name: &str) {
        self.inner.insert(name.to_string());
    }

    #[allow(dead_code)]
    pub fn remove(&mut self, name: &str) {
        self.inner.remove(name);
    }

    pub fn names(&self) -> Vec<String> {
        self.inner.iter().cloned().collect()
    }

    #[allow(dead_code)]
    pub fn merge(&mut self, other: &PermissionSet) {
        for name in &other.inner {
            self.inner.insert(name.clone());
        }
    }
}

/// Builds the permission matrix shown in the module manager.
pub fn describe(manifest_permissions: &[String], granted: &PermissionSet) -> Vec<PermissionState> {
    let mut out: Vec<PermissionState> = KNOWN
        .iter()
        .map(|spec| PermissionState {
            name: spec.name.to_string(),
            title: spec.title.to_string(),
            description: spec.description.to_string(),
            risk: spec.risk.to_string(),
            required: manifest_permissions.iter().any(|p| p == spec.name),
            granted: granted.contains(spec.name),
            implicit: spec.name == LOG_WRITE,
            auto_grant: spec.auto_grant,
        })
        .collect();

    for name in manifest_permissions {
        if !is_known(name) {
            out.push(PermissionState {
                name: name.clone(),
                title: "Unknown permission".to_string(),
                description: "This permission is not implemented by the current core build."
                    .to_string(),
                risk: "high".to_string(),
                required: true,
                granted: false,
                implicit: false,
                auto_grant: false,
            });
        }
    }

    out
}
