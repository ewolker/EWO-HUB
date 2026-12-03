use serde::{Deserialize, Serialize};
use tauri::State;

use crate::core::app::AppContext;
use crate::plugin::api::CORE_API_VERSION;
use crate::plugin::permissions;

/// Static information about the running application.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub name: String,
    pub version: String,
    pub core_api_version: String,
    pub platform: String,
    pub data_dir: String,
    pub startup_ms: f64,
    pub modules_installed: usize,
    pub modules_enabled: usize,
    pub uptime_ms: u64,
    pub theme: String,
    pub accent: String,
    pub phase: String,
}

#[tauri::command]
pub fn get_app_info(context: State<'_, AppContext>) -> AppInfo {
    let settings = context.config.snapshot().settings;
    let modules = context.plugins.discover();

    AppInfo {
        name: "EWO HUB".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        core_api_version: CORE_API_VERSION.to_string(),
        platform: format!("{} / {}", std::env::consts::OS, std::env::consts::ARCH),
        data_dir: context.data_dir.to_string_lossy().to_string(),
        startup_ms: context
            .startup_ms
            .load(std::sync::atomic::Ordering::Relaxed) as f64,
        modules_installed: modules.len(),
        modules_enabled: modules.iter().filter(|module| module.enabled).count(),
        uptime_ms: context.uptime_ms(),
        theme: settings.theme,
        accent: settings.accent,
        phase: context.phase.read().unwrap().as_str().to_string(),
    }
}

/// Reports the moment the interface painted its first frame.
#[tauri::command]
pub fn report_first_paint(context: State<'_, AppContext>, elapsed_ms: f64) {
    {
        let mut metrics = context.metrics.write().unwrap();
        metrics.first_paint_ms = Some(elapsed_ms);
    }
    context
        .logger
        .info("core", format!("first paint in {elapsed_ms:.1} ms"));
}

/// All permissions the current core build is able to enforce.
#[tauri::command]
pub fn get_permissions_catalog() -> Vec<permissions::PermissionSpec> {
    permissions::KNOWN.to_vec()
}

/// Opens an https link in the default browser.
///
/// Only https is accepted: a module cannot use this to launch local files or
/// custom protocol handlers.
#[tauri::command]
pub fn open_external_url(url: String) -> crate::core::error::AppResult<()> {
    if !url.starts_with("https://") || url.len() > 2048 {
        return Err(crate::core::error::AppError::permission_denied(
            "only https links can be opened",
        ));
    }
    open_in_browser(&url)
}

#[cfg(windows)]
fn open_in_browser(url: &str) -> crate::core::error::AppResult<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let operation: Vec<u16> = "open\0".encode_utf16().collect();
    let target: Vec<u16> = url.encode_utf16().chain(std::iter::once(0)).collect();
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW returns a value greater than 32 on success.
    if result as isize <= 32 {
        return Err(crate::core::error::AppError::Config(
            "the system browser could not be started".to_string(),
        ));
    }
    Ok(())
}

#[cfg(not(windows))]
fn open_in_browser(_url: &str) -> crate::core::error::AppResult<()> {
    Err(crate::core::error::AppError::Config(
        "opening a browser is implemented on Windows only".to_string(),
    ))
}
