use tauri::State;

use crate::core::app::AppContext;
use crate::core::config::Settings;
use crate::core::error::AppResult;
use crate::core::logging::LogLevel;

const ACCENTS: &[&str] = &["green", "cyan", "amber", "violet"];
const LOCALES: &[&str] = &["en", "ru"];
const PAGES: &[&str] = &["home", "modules", "store", "settings"];

#[tauri::command]
pub fn get_settings(context: State<'_, AppContext>) -> Settings {
    context.config.snapshot().settings
}

#[tauri::command]
pub fn update_settings(context: State<'_, AppContext>, settings: Settings) -> AppResult<Settings> {
    let mut settings = settings;
    settings.theme = "dark".to_string();
    if !ACCENTS.contains(&settings.accent.as_str()) {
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
