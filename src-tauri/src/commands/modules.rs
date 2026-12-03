use serde_json::Value;
use tauri::State;

use crate::core::app::AppContext;
use crate::core::error::{AppError, AppResult};
use crate::plugin::api::{ModuleInfo, ModuleView};
use crate::plugin::package::PackagePreview;

#[tauri::command]
pub fn list_modules(context: State<'_, AppContext>) -> Vec<ModuleInfo> {
    context.plugins.discover()
}

/// Renders the initial view of a module.
#[tauri::command]
pub async fn describe_module(context: State<'_, AppContext>, id: String) -> AppResult<ModuleView> {
    let manager = context.inner().plugins.clone();
    tauri::async_runtime::spawn_blocking(move || manager.describe(&id))
        .await
        .map_err(|err| AppError::plugin(format!("module task failed: {err}")))?
}

/// Forwards an interaction to a module and returns the updated view.
#[tauri::command]
pub async fn dispatch_module_event(
    context: State<'_, AppContext>,
    id: String,
    event: Value,
) -> AppResult<ModuleView> {
    let manager = context.inner().plugins.clone();
    tauri::async_runtime::spawn_blocking(move || manager.dispatch(&id, event))
        .await
        .map_err(|err| AppError::plugin(format!("module task failed: {err}")))?
}

/// Opens a module: the sandbox is created on demand.
#[tauri::command]
pub async fn activate_module(context: State<'_, AppContext>, id: String) -> AppResult<ModuleView> {
    let manager = context.inner().plugins.clone();
    tauri::async_runtime::spawn_blocking(move || manager.activate(&id))
        .await
        .map_err(|err| AppError::plugin(format!("module task failed: {err}")))?
}

/// Closes a module and releases its sandbox.
#[tauri::command]
pub fn deactivate_module(context: State<'_, AppContext>, id: String) {
    context.plugins.deactivate(&id);
}

/// Installs a module from a local directory.
#[tauri::command]
pub async fn install_module(context: State<'_, AppContext>, path: String) -> AppResult<ModuleInfo> {
    let source = std::path::PathBuf::from(&path);
    if !source.is_dir() {
        return Err(AppError::plugin(format!("'{path}' is not a directory")));
    }
    let manager = context.inner().plugins.clone();
    tauri::async_runtime::spawn_blocking(move || manager.install_from_dir(&source, false))
        .await
        .map_err(|err| AppError::plugin(format!("install task failed: {err}")))?
}

/// Reads the manifest of an `.ehub` package without installing it.
#[tauri::command]
pub async fn inspect_module_package(
    context: State<'_, AppContext>,
    path: String,
) -> AppResult<PackagePreview> {
    let manager = context.inner().plugins.clone();
    tauri::async_runtime::spawn_blocking(move || {
        manager.inspect_package(&std::path::PathBuf::from(path))
    })
    .await
    .map_err(|err| AppError::plugin(format!("package task failed: {err}")))?
}

/// Installs a module from an `.ehub` package.
#[tauri::command]
pub async fn install_module_package(
    context: State<'_, AppContext>,
    path: String,
) -> AppResult<ModuleInfo> {
    let manager = context.inner().plugins.clone();
    tauri::async_runtime::spawn_blocking(move || {
        manager.install_package(&std::path::PathBuf::from(path))
    })
    .await
    .map_err(|err| AppError::plugin(format!("install task failed: {err}")))?
}

/// Removes a module.
#[tauri::command]
pub async fn uninstall_module(context: State<'_, AppContext>, id: String) -> AppResult<()> {
    let manager = context.inner().plugins.clone();
    tauri::async_runtime::spawn_blocking(move || manager.uninstall(&id))
        .await
        .map_err(|err| AppError::plugin(format!("uninstall task failed: {err}")))?
}

/// Enables or disables a module.
#[tauri::command]
pub fn set_module_enabled(
    context: State<'_, AppContext>,
    id: String,
    enabled: bool,
) -> AppResult<ModuleInfo> {
    context.plugins.set_enabled(&id, enabled)
}

/// Grants or revokes a permission.
#[tauri::command]
pub fn set_module_permission(
    context: State<'_, AppContext>,
    id: String,
    permission: String,
    granted: bool,
) -> AppResult<ModuleInfo> {
    context.plugins.set_permission(&id, &permission, granted)
}
