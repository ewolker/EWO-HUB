use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tauri::State;

use crate::core::app::AppContext;

const TOKEN_WHITELIST: &[&str] = &[
    "--accent",
    "--accent-soft",
    "--accent-line",
    "--bg-root",
    "--bg-shell",
    "--bg-panel",
    "--bg-raised",
    "--bg-hover",
    "--bg-active",
    "--border",
    "--border-strong",
    "--text",
    "--text-dim",
    "--text-faint",
    "--radius",
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThemeMeta {
    pub id: String,
    pub name: String,
    pub base: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomTheme {
    pub name: String,
    pub base: String,
    pub tokens: Map<String, Value>,
}

fn themes_dir(context: &AppContext) -> PathBuf {
    context.data_dir.join("themes")
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn valid_value(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() == 7 && bytes[0] == b'#' && bytes[1..].iter().all(u8::is_ascii_hexdigit) {
        return true;
    }
    if (value.starts_with("rgb(") || value.starts_with("rgba(")) && value.ends_with(')') {
        return value[value.find('(').unwrap_or(0) + 1..value.len() - 1]
            .chars()
            .all(|c| c.is_ascii_digit() || c == '.' || c == ',' || c == ' ' || c == '%');
    }
    for suffix in ["px", "ms"] {
        if let Some(prefix) = value.strip_suffix(suffix) {
            if prefix.parse::<f64>().is_ok() {
                return true;
            }
        }
    }
    false
}

fn parse_theme(raw: &str) -> Result<CustomTheme, String> {
    if raw.len() > 64 * 1024 {
        return Err("theme file is too large (max 64 KB)".into());
    }
    let value: Value =
        serde_json::from_str(raw).map_err(|err| format!("invalid theme JSON: {err}"))?;
    let name = value
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| "theme 'name' is required".to_string())?;
    if name.is_empty() || name.chars().count() > 40 {
        return Err("theme 'name' must be 1..40 characters".into());
    }
    let base = value
        .get("base")
        .and_then(Value::as_str)
        .ok_or_else(|| "theme 'base' is required".to_string())?;
    if !matches!(base, "terminal" | "win11" | "glass" | "eva" | "eva-modern") {
        return Err("theme 'base' must be terminal, win11, glass, eva or eva-modern".into());
    }
    let object = value
        .get("tokens")
        .and_then(Value::as_object)
        .ok_or_else(|| "theme 'tokens' must be an object".to_string())?;
    let mut tokens = Map::new();
    for (key, token) in object {
        if !TOKEN_WHITELIST.contains(&key.as_str()) {
            return Err(format!("theme token '{key}' is not allowed"));
        }
        let text = token
            .as_str()
            .ok_or_else(|| format!("theme token '{key}' must be a string"))?;
        if !valid_value(text) {
            return Err(format!("theme token '{key}' has an invalid value"));
        }
        tokens.insert(key.clone(), Value::String(text.to_string()));
    }
    Ok(CustomTheme {
        name: name.to_string(),
        base: base.to_string(),
        tokens,
    })
}

/// Turns an arbitrary file name into a safe theme id: `My Theme.json` becomes
/// `my-theme`. The id is also the file name, so it has to stay conservative.
fn slugify(stem: &str) -> String {
    let mut out = String::with_capacity(stem.len());
    for ch in stem.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        } else if !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.len() > 48 {
        trimmed[..48].trim_end_matches('-').to_string()
    } else {
        trimmed
    }
}

fn theme_from_path(path: &Path) -> Result<(String, CustomTheme), String> {
    let meta = std::fs::metadata(path).map_err(|err| err.to_string())?;
    if meta.len() > 64 * 1024 {
        return Err("theme file is too large (max 64 KB)".into());
    }
    let raw = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
    let id = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .map(slugify)
        .unwrap_or_default();
    if !valid_id(&id) {
        return Err("theme file name must contain letters or digits".into());
    }
    Ok((id.clone(), parse_theme(&raw)?))
}

#[tauri::command]
pub fn list_custom_themes(context: State<'_, AppContext>) -> Vec<ThemeMeta> {
    let mut out = Vec::new();
    let entries = match std::fs::read_dir(themes_dir(&context)) {
        Ok(entries) => entries,
        Err(_) => return out,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        if let Ok(Some((id, theme))) = theme_from_path(&path).map(Some) {
            out.push(ThemeMeta {
                id,
                name: theme.name,
                base: theme.base,
            });
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

#[tauri::command]
pub fn read_custom_theme(
    context: State<'_, AppContext>,
    id: String,
) -> Result<CustomTheme, String> {
    if !valid_id(&id) || id.contains("..") {
        return Err("bad theme id".into());
    }
    let path = themes_dir(&context).join(format!("{id}.json"));
    let raw = std::fs::read_to_string(path).map_err(|err| err.to_string())?;
    parse_theme(&raw)
}

#[tauri::command]
pub fn import_theme(context: State<'_, AppContext>, path: String) -> Result<String, String> {
    let source = std::path::PathBuf::from(&path);
    if source.extension().and_then(|ext| ext.to_str()) != Some("json") {
        return Err("theme must be a .json file".into());
    }
    let (id, _theme) = theme_from_path(&source)?;
    let raw = std::fs::read_to_string(&source).map_err(|err| err.to_string())?;
    parse_theme(&raw)?;
    let target = themes_dir(&context).join(format!("{id}.json"));
    std::fs::copy(&source, target).map_err(|err| err.to_string())?;
    Ok(id)
}

#[tauri::command]
pub fn delete_custom_theme(context: State<'_, AppContext>, id: String) -> Result<(), String> {
    if !valid_id(&id) || id.contains("..") {
        return Err("bad theme id".into());
    }
    let path = themes_dir(&context).join(format!("{id}.json"));
    std::fs::remove_file(path).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_whitelist_accepts_known_tokens() {
        let raw = r##"{
            "name": "My theme", "base": "win11",
            "tokens": { "--accent": "#58a6ff", "--radius": "8px", "--accent-soft": "rgba(88, 166, 255, 0.12)" }
        }"##;
        let theme = parse_theme(raw).expect("valid theme");
        assert_eq!(theme.base, "win11");
        assert_eq!(theme.tokens.len(), 3);
    }

    #[test]
    fn theme_whitelist_rejects_unknown_token_and_value() {
        let bad_key = r##"{"name":"x","base":"glass","tokens":{"--shadow":"#000000"}}"##;
        assert!(parse_theme(bad_key).is_err());
        let bad_value = r##"{"name":"x","base":"glass","tokens":{"--accent":"red"}}"##;
        assert!(parse_theme(bad_value).is_err());
        let bad_base = r#"{"name":"x","base":"dark","tokens":{}}"#;
        assert!(parse_theme(bad_base).is_err());
    }

    #[test]
    fn file_names_become_safe_ids() {
        assert_eq!(slugify("My Theme"), "my-theme");
        assert_eq!(slugify("  neon  night!!  "), "neon-night");
        assert_eq!(slugify("UPPER_case-1"), "upper-case-1");
        assert_eq!(slugify("---"), "");
        assert!(valid_id(&slugify("Theme_№1")));
    }
}
