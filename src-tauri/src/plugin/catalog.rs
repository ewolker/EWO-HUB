use serde::{Deserialize, Serialize};

/// Entry of the (demonstration) extension catalog.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatalogItem {
    pub id: String,
    pub name: String,
    pub summary: String,
    pub vendor: String,
    pub version: String,
    /// `planned`, `local` or `installed`.
    pub kind: String,
    pub status: String,
    pub tags: Vec<String>,
    pub notes: String,
}

/// Catalog shipped with the core build.
///
/// The registry marks an entry as installed when a module with the same id is
/// present, so the identifiers here must match `manifest.json`.
pub fn catalog() -> Vec<CatalogItem> {
    vec![
        CatalogItem {
            id: "hub.demo.diagnostics".to_string(),
            name: "Diagnostics".to_string(),
            summary: "Reference module shipped with the core. Shows host metrics, persisted state and the event bus."
                .to_string(),
            vendor: "EWO HUB".to_string(),
            version: "0.1.0".to_string(),
            kind: "local".to_string(),
            status: "available".to_string(),
            tags: vec!["demo".into(), "metrics".into(), "reference".into()],
            notes: "Installed together with the application.".to_string(),
        },
        CatalogItem {
            id: "hub.im.telegram".to_string(),
            name: "Telegram".to_string(),
            summary: "Telegram client with chats and media rendering.".to_string(),
            vendor: "EWO HUB".to_string(),
            version: "0.0.0".to_string(),
            kind: "planned".to_string(),
            status: "planned".to_string(),
            tags: vec!["messenger".into(), "media".into()],
            notes: "Planned only: needs a rich UI module type, network transport and event delivery; see docs/TELEGRAM.md."
                .to_string(),
        },
        CatalogItem {
            id: "yandex.music".to_string(),
            name: "Yandex Music".to_string(),
            summary: "Search, library and playback for Yandex Music.".to_string(),
            vendor: "EWO HUB".to_string(),
            version: "0.2.4".to_string(),
            kind: "local".to_string(),
            status: "available".to_string(),
            tags: vec!["music".into(), "playback".into()],
            notes: "Uses an unofficial community-documented API; requests may break when the service changes."
                .to_string(),
        },
    ]
}
