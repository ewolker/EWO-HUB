use tauri::State;

use crate::core::app::AppContext;
use crate::core::config::{is_hex_color, sanitize_base_color, sanitize_text_color, Settings};
use crate::core::error::AppResult;
use crate::core::logging::LogLevel;

const ACCENTS: &[&str] = &["green", "cyan", "amber", "violet", "red", "blue"];
const LOCALES: &[&str] = &["en", "ru"];
const PAGES: &[&str] = &["home", "modules", "store", "settings"];

#[tauri::command]
pub fn get_settings(context: State<'_, AppContext>) -> Settings {
    context.config.snapshot().settings
}

#[tauri::command]
pub fn update_settings(context: State<'_, AppContext>, settings: Settings) -> AppResult<Settings> {
    let mut settings = settings;
    if settings.theme == "dark" {
        settings.theme = "terminal".into();
    }
    let ok = matches!(
        settings.theme.as_str(),
        "terminal" | "win11" | "glass" | "eva" | "eva-modern"
    ) || (settings.theme.starts_with("custom:")
        && settings.theme[7..]
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !settings.theme[7..].is_empty());
    if !ok {
        settings.theme = "terminal".into();
    }
    // A theme switch starts from the new theme's standard tone. Keeping the
    // old base colour would tint a palette the user did not choose.
    if settings.theme != context.config.snapshot().settings.theme {
        settings.base_color = None;
    }
    settings.base_color = sanitize_base_color(settings.base_color);
    settings.text_color = sanitize_text_color(settings.text_color);
    if settings.accent == "custom" {
        if !is_hex_color(&settings.custom_accent) {
            settings.custom_accent = "#f5b942".to_string();
        }
    } else if !ACCENTS.contains(&settings.accent.as_str()) {
        settings.accent = "green".to_string();
    }
    if !PAGES.contains(&settings.startup_page.as_str()) {
        settings.startup_page = "home".to_string();
    }
    if !LOCALES.contains(&settings.locale.as_str()) {
        settings.locale = "ru".to_string();
    }
    settings.font_scale = settings.font_scale.clamp(0.8, 1.6);
    settings.tick_interval_ms = settings.tick_interval_ms.clamp(250, 10_000);
    settings.max_log_entries = settings.max_log_entries.clamp(32, 4096);
    if LogLevel::parse(&settings.log_level).is_none() {
        settings.log_level = "info".to_string();
    }
    settings.ui.sidebar_width = settings.ui.sidebar_width.clamp(200, 420);
    settings.ui.dock_width = settings.ui.dock_width.clamp(300, 560);
    if !matches!(settings.ui.dock_tab.as_str(), "text" | "queue") {
        settings.ui.dock_tab = "text".to_string();
    }
    if !matches!(settings.ui.density.as_str(), "normal" | "compact") {
        settings.ui.density = "normal".to_string();
    }
    settings.ui.wallpaper_opacity = settings.ui.wallpaper_opacity.clamp(0.02, 0.8);
    settings.ui.wallpaper_dim = settings.ui.wallpaper_dim.clamp(0.0, 0.7);
    settings.ui.wallpaper_blur = settings.ui.wallpaper_blur.clamp(0.0, 12.0);

    let stored = context
        .config
        .update(|config| {
            config.settings = settings.clone();
        })
        .map(|_| settings.clone())?;

    if let Some(level) = LogLevel::parse(&stored.log_level) {
        context.logger.set_level(level);
    }
    context
        .logger
        .info("settings", "settings updated by the user");

    Ok(stored)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_color_accepts_only_hex_and_normalises_case() {
        assert_eq!(
            sanitize_base_color(Some("#0A1010".into())),
            Some("#0a1010".into())
        );
        assert_eq!(sanitize_base_color(Some("green".into())), None);
        assert_eq!(sanitize_base_color(Some("#12345".into())), None);
        assert_eq!(sanitize_base_color(None), None);
    }
}
