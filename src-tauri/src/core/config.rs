use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

use serde::de::{self, Visitor};
use serde::{Deserialize, Serialize};

use crate::core::error::AppResult;
use crate::core::locale::system_locale;

const CONFIG_FILE: &str = "config.json";
const CONFIG_VERSION: u32 = 1;

/// Returns true when `value` is a `#RRGGBB` colour.
pub(crate) fn is_hex_color(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit)
}

/// Keeps an optional base tone only when it is a valid hex colour.
pub(crate) fn sanitize_base_color(value: Option<String>) -> Option<String> {
    sanitize_hex_color(value)
}

/// Keeps an optional text colour only when it is a valid hex colour.
pub(crate) fn sanitize_text_color(value: Option<String>) -> Option<String> {
    sanitize_hex_color(value)
}

fn sanitize_hex_color(value: Option<String>) -> Option<String> {
    value
        .filter(|value| is_hex_color(value))
        .map(|value| value.to_ascii_lowercase())
}

/// Accepts both integers and floating point pixel values from older clients.
/// The stored type stays `u32`; `update_settings` applies the final clamp.
fn len_u32<'de, D>(deserializer: D) -> Result<u32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct LenVisitor;
    impl<'de> Visitor<'de> for LenVisitor {
        type Value = u32;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an integer or float length")
        }

        fn visit_u64<E: de::Error>(self, value: u64) -> Result<u32, E> {
            Ok(value as u32)
        }

        fn visit_i64<E: de::Error>(self, value: i64) -> Result<u32, E> {
            Ok(value.max(0) as u32)
        }

        fn visit_f64<E: de::Error>(self, value: f64) -> Result<u32, E> {
            Ok(if value.is_finite() {
                value.round().max(0.0) as u32
            } else {
                0
            })
        }
    }
    deserializer.deserialize_any(LenVisitor)
}

/// Legacy configs have no custom accent; keep a valid amber fallback.
fn default_custom_accent() -> String {
    "#f5b942".into()
}

fn default_wallpaper_opacity() -> f64 {
    0.18
}

fn default_wallpaper_dim() -> f64 {
    0.35
}

/// Feature flags are enabled unless the user turned them off.
fn default_true() -> bool {
    true
}

/// Additive shell layout preferences. Old configs are missing the whole object
/// and receive these defaults on load.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UiSettings {
    #[serde(deserialize_with = "len_u32")]
    pub sidebar_width: u32,
    pub sidebar_collapsed: bool,
    #[serde(deserialize_with = "len_u32")]
    pub dock_width: u32,
    pub dock_open: bool,
    pub dock_tab: String,
    pub mini_lyrics: bool,
    pub karaoke_auto_scroll: bool,
    pub density: String,
    #[serde(default)]
    pub wallpaper: String,
    #[serde(default = "default_wallpaper_opacity")]
    pub wallpaper_opacity: f64,
    #[serde(default = "default_wallpaper_dim")]
    pub wallpaper_dim: f64,
    #[serde(default)]
    pub wallpaper_blur: f64,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            sidebar_width: 260,
            sidebar_collapsed: false,
            dock_width: 380,
            dock_open: false,
            dock_tab: "text".to_string(),
            mini_lyrics: true,
            karaoke_auto_scroll: true,
            density: "normal".to_string(),
            wallpaper: String::new(),
            wallpaper_opacity: 0.18,
            wallpaper_dim: 0.35,
            wallpaper_blur: 0.0,
        }
    }
}

/// User facing application settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Interface language. A fresh installation takes the language of the system.
    #[serde(default = "system_locale")]
    pub locale: String,
    pub theme: String,
    pub accent: String,
    #[serde(default = "default_custom_accent")]
    pub custom_accent: String,
    /// Optional base tone of the theme. `None` keeps the theme's own palette.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_color: Option<String>,
    /// Optional main text colour. `None` follows the active theme palette.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_color: Option<String>,
    pub startup_page: String,
    pub reduced_motion: bool,
    pub font_scale: f64,
    pub tick_interval_ms: u64,
    pub log_level: String,
    pub max_log_entries: usize,
    pub show_internal_logs: bool,
    /// Public lyrics providers. Both are on by default; disabling one only
    /// skips it, it does not grant any additional rights to the others.
    #[serde(default = "default_true")]
    pub lyrics_genius: bool,
    #[serde(default = "default_true")]
    pub lyrics_ovh: bool,
    #[serde(default)]
    pub ui: UiSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            locale: system_locale(),
            theme: "terminal".to_string(),
            accent: "green".to_string(),
            custom_accent: default_custom_accent(),
            base_color: None,
            text_color: None,
            startup_page: "home".to_string(),
            reduced_motion: false,
            font_scale: 1.0,
            tick_interval_ms: 1000,
            log_level: "info".to_string(),
            max_log_entries: 512,
            show_internal_logs: false,
            lyrics_genius: true,
            lyrics_ovh: true,
            ui: UiSettings::default(),
        }
    }
}

/// Registry entry of an installed module.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModuleRecord {
    pub id: String,
    pub name: String,
    pub version: String,
    /// Directory the module was installed from.
    pub source: String,
    pub enabled: bool,
    pub installed_at: String,
    /// Permissions the user granted to this module.
    pub grants: Vec<String>,
    pub builtin: bool,
}

/// Persisted application configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Config {
    pub version: u32,
    pub settings: Settings,
    pub modules: Vec<ModuleRecord>,
    #[serde(default)]
    pub music_edition: ewo_music_core::TrackSearchEdition,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: CONFIG_VERSION,
            settings: Settings::default(),
            modules: Vec::new(),
            music_edition: Default::default(),
        }
    }
}

/// Thread safe, atomically persisted configuration store.
pub struct ConfigStore {
    path: PathBuf,
    inner: RwLock<Config>,
}

impl ConfigStore {
    /// Loads the configuration, falling back to defaults for a missing or
    /// corrupted file.
    pub fn load(dir: &Path) -> AppResult<Self> {
        let path = dir.join(CONFIG_FILE);
        let mut config = if path.exists() {
            match fs::read_to_string(&path) {
                Ok(raw) => serde_json::from_str::<Config>(&raw).unwrap_or_else(|err| {
                    eprintln!("config: falling back to defaults ({err})");
                    Config::default()
                }),
                Err(err) => {
                    eprintln!("config: falling back to defaults ({err})");
                    Config::default()
                }
            }
        } else {
            Config::default()
        };
        if config.settings.theme == "dark" {
            config.settings.theme = "terminal".to_string();
        }
        // A hand-edited or corrupted base tone must not leak into the UI as an
        // invalid CSS colour; dropping it falls back to the theme palette.
        config.settings.base_color = sanitize_base_color(config.settings.base_color.take());
        config.settings.text_color = sanitize_text_color(config.settings.text_color.take());

        Ok(Self {
            path,
            inner: RwLock::new(config),
        })
    }

    #[allow(dead_code)]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns a copy of the current configuration.
    pub fn snapshot(&self) -> Config {
        self.inner.read().unwrap().clone()
    }

    pub fn music_edition(&self) -> ewo_music_core::TrackSearchEdition {
        self.inner.read().unwrap().music_edition
    }

    pub fn set_music_edition(
        &self,
        edition: ewo_music_core::TrackSearchEdition,
    ) -> AppResult<bool> {
        let mut current = self.inner.write().unwrap();
        if current.music_edition == edition {
            return Ok(false);
        }
        let mut next = current.clone();
        next.music_edition = edition;
        self.persist(&next)?;
        *current = next;
        Ok(true)
    }

    /// Mutates the configuration and persists it to disk.
    pub fn update<R>(&self, mutate: impl FnOnce(&mut Config) -> R) -> AppResult<R> {
        let mut guard = self.inner.write().unwrap();
        let outcome = mutate(&mut guard);
        self.persist(&guard)?;
        Ok(outcome)
    }

    fn persist(&self, config: &Config) -> AppResult<()> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let data = serde_json::to_vec_pretty(config)?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, data)?;
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    /// Returns the registry record of a module, if it is known.
    pub fn module(&self, id: &str) -> Option<ModuleRecord> {
        self.inner
            .read()
            .unwrap()
            .modules
            .iter()
            .find(|record| record.id == id)
            .cloned()
    }

    /// Upserts a registry record.
    pub fn upsert_module(&self, record: ModuleRecord) -> AppResult<()> {
        self.update(
            |config| match config.modules.iter_mut().find(|item| item.id == record.id) {
                Some(existing) => *existing = record,
                None => config.modules.push(record),
            },
        )
    }

    /// Removes a registry record.
    pub fn remove_module(&self, id: &str) -> AppResult<()> {
        self.update(|config| {
            config.modules.retain(|record| record.id != id);
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_widths_accept_fractional_json_values() {
        let settings: Settings = serde_json::from_str(
            r#"{
                "locale": "ru", "theme": "dark", "accent": "green",
                "startupPage": "home", "reducedMotion": false, "fontScale": 1.0,
                "tickIntervalMs": 1000, "logLevel": "info", "maxLogEntries": 512,
                "showInternalLogs": false,
                "ui": { "sidebarWidth": 327.33, "dockWidth": 380.9 }
            }"#,
        )
        .expect("fractional widths are tolerated");
        assert_eq!(settings.ui.sidebar_width, 327);
        assert_eq!(settings.ui.dock_width, 381);
        assert_eq!(settings.custom_accent, "#f5b942");
        assert!(settings.lyrics_genius);
        assert!(settings.lyrics_ovh);
    }

    #[test]
    fn lyrics_provider_flags_are_explicit_and_round_trip() {
        let settings: Settings = serde_json::from_str(r#"{"lyricsGenius":false,"lyricsOvh":true}"#)
            .expect("flags are read from an old config");
        assert!(!settings.lyrics_genius);
        assert!(settings.lyrics_ovh);
        let value = serde_json::to_value(&settings).expect("serialize");
        assert_eq!(
            value
                .get("lyricsGenius")
                .and_then(serde_json::Value::as_bool),
            Some(false)
        );
        assert_eq!(
            value.get("lyricsOvh").and_then(serde_json::Value::as_bool),
            Some(true)
        );
    }

    #[test]
    fn old_settings_without_custom_accent_are_read() {
        let settings: Settings = serde_json::from_str(
            r#"{
                "locale": "ru", "theme": "dark", "accent": "green",
                "startupPage": "home", "reducedMotion": false, "fontScale": 1.0,
                "tickIntervalMs": 1000, "logLevel": "info", "maxLogEntries": 512,
                "showInternalLogs": false
            }"#,
        )
        .expect("old config is still valid");
        assert_eq!(settings.custom_accent, "#f5b942");
        assert!(settings.lyrics_genius);
        assert!(settings.lyrics_ovh);
        assert!(settings.base_color.is_none());
        assert_eq!(settings.ui.wallpaper, "");
        assert!((settings.ui.wallpaper_opacity - 0.18).abs() < f64::EPSILON);
        assert!((settings.ui.wallpaper_dim - 0.35).abs() < f64::EPSILON);
        assert!(settings.ui.wallpaper_blur.abs() < f64::EPSILON);
    }

    #[test]
    fn base_color_is_optional_and_omitted_when_unset() {
        let settings: Settings = serde_json::from_str(
            r##"{
                "locale": "ru", "theme": "glass", "accent": "green",
                "baseColor": "#0A1010",
                "startupPage": "home", "reducedMotion": false, "fontScale": 1.0,
                "tickIntervalMs": 1000, "logLevel": "info", "maxLogEntries": 512,
                "showInternalLogs": false
            }"##,
        )
        .expect("base colour is accepted");
        assert_eq!(settings.base_color.as_deref(), Some("#0A1010"));

        let encoded = serde_json::to_value(Settings::default()).expect("settings serialise");
        assert!(encoded.get("baseColor").is_none());
    }

    #[test]
    fn base_color_survives_a_config_store_round_trip() {
        let dir = std::env::temp_dir().join(format!("ph-config-base-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create config dir");

        let store = ConfigStore::load(&dir).expect("load config");
        store
            .update(|config| config.settings.base_color = Some("#120c17".into()))
            .expect("persist base colour");
        drop(store);

        let reloaded = ConfigStore::load(&dir).expect("reload config");
        assert_eq!(
            reloaded.snapshot().settings.base_color.as_deref(),
            Some("#120c17")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn base_color_is_sanitized_when_the_config_is_loaded() {
        let dir = std::env::temp_dir().join(format!("ph-config-base-load-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create config dir");

        let raw = r##"{
            "version": 1,
            "settings": { "baseColor": "green" },
            "modules": []
        }"##;
        std::fs::write(dir.join(CONFIG_FILE), raw).expect("seed config");
        let store = ConfigStore::load(&dir).expect("load config");
        assert!(store.snapshot().settings.base_color.is_none());

        let raw = r##"{
            "version": 1,
            "settings": { "baseColor": "#0A1010" },
            "modules": []
        }"##;
        std::fs::write(dir.join(CONFIG_FILE), raw).expect("seed config");
        let store = ConfigStore::load(&dir).expect("reload config");
        assert_eq!(
            store.snapshot().settings.base_color.as_deref(),
            Some("#0a1010")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_dark_theme_migrates_on_load() {
        let dir = std::env::temp_dir().join(format!("ph-config-migrate-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let raw = r#"{
            "version": 1,
            "settings": {
                "locale": "ru", "theme": "dark", "accent": "green",
                "startupPage": "home", "reducedMotion": false, "fontScale": 1.0,
                "tickIntervalMs": 1000, "logLevel": "info", "maxLogEntries": 512,
                "showInternalLogs": false
            },
            "modules": []
        }"#;
        std::fs::write(dir.join(CONFIG_FILE), raw).expect("seed config");
        let store = ConfigStore::load(&dir).expect("load config");
        assert_eq!(store.snapshot().settings.theme, "terminal");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
