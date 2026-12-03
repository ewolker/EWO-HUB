use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Version of the plugin ABI implemented by this core build.
pub const CORE_API_VERSION: &str = "1.0.0";

/// Information about a single module as exposed to the frontend.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModuleInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: Option<String>,
    pub installed_at: String,
    pub enabled: bool,
    pub builtin: bool,
    pub runtime: String,
    pub api_version: String,
    pub core_api_version: String,
    pub compatible: bool,
    pub status: String,
    pub status_detail: Option<String>,
    pub issues: Vec<String>,
    pub permissions: Vec<PermissionState>,
    pub capabilities: Vec<String>,
    pub directory: String,
    pub manifest_path: String,
}

/// Permission as seen by the user: declared, granted or missing.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PermissionState {
    pub name: String,
    pub title: String,
    pub description: String,
    pub risk: String,
    pub required: bool,
    pub granted: bool,
    pub implicit: bool,
    pub auto_grant: bool,
}

/// A rendered module frame: the declarative UI tree plus its revision counter.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModuleView {
    pub module_id: String,
    pub revision: u64,
    pub ui: Value,
}
