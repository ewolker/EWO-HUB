use tauri::State;

use crate::core::app::AppContext;
use crate::plugin::catalog::CatalogItem;

#[tauri::command]
pub fn get_catalog(context: State<'_, AppContext>) -> Vec<CatalogItem> {
    context.plugins.catalog()
}
