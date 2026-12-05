use std::path::{Path, PathBuf};

use base64::Engine;
use tauri::State;

use crate::core::app::AppContext;

const MAX_BYTES: u64 = 8 * 1024 * 1024;

fn wallpapers_dir(context: &AppContext) -> PathBuf {
    context.data_dir.join("wallpapers")
}

/// Detects the image type from the file signature instead of the extension:
/// the dialog filter is a hint, not a guarantee.
fn image_kind(bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Some(("png", "image/png"));
    }
    if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some(("jpg", "image/jpeg"));
    }
    if bytes.len() > 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(("webp", "image/webp"));
    }
    None
}

fn remove_current(dir: &Path) -> Result<(), String> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err.to_string()),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.file_stem().and_then(|stem| stem.to_str()) == Some("current") {
            std::fs::remove_file(path).map_err(|err| err.to_string())?;
        }
    }
    Ok(())
}

#[tauri::command]
pub fn import_wallpaper(context: State<'_, AppContext>, path: String) -> Result<String, String> {
    let source = PathBuf::from(&path);
    let meta = std::fs::metadata(&source).map_err(|err| err.to_string())?;
    if !meta.is_file() {
        return Err("not a file".into());
    }
    if meta.len() > MAX_BYTES {
        return Err("file too large (max 8 MB)".into());
    }
    let bytes = std::fs::read(&source).map_err(|err| err.to_string())?;
    let (ext, _mime) = image_kind(&bytes).ok_or_else(|| "unsupported format".to_string())?;

    let dir = wallpapers_dir(&context);
    std::fs::create_dir_all(&dir).map_err(|err| err.to_string())?;
    remove_current(&dir)?;

    let name = format!("current.{ext}");
    std::fs::write(dir.join(&name), bytes).map_err(|err| err.to_string())?;
    Ok(name)
}

#[tauri::command]
pub fn read_wallpaper(
    context: State<'_, AppContext>,
    name: String,
) -> Result<Option<(String, String)>, String> {
    if name.is_empty() {
        return Ok(None);
    }
    let path = Path::new(&name);
    if path.components().count() != 1 || !name.starts_with("current.") {
        return Err("bad wallpaper name".into());
    }
    let full = wallpapers_dir(&context).join(path);
    match std::fs::read(&full) {
        Ok(bytes) => {
            let (_, mime) = image_kind(&bytes).unwrap_or(("", "application/octet-stream"));
            Ok(Some((
                mime.to_string(),
                base64::engine::general_purpose::STANDARD.encode(bytes),
            )))
        }
        // A config from another machine may point at a file that is gone.
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.to_string()),
    }
}

#[tauri::command]
pub fn delete_wallpaper(context: State<'_, AppContext>) -> Result<(), String> {
    remove_current(&wallpapers_dir(&context))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_kind_detects_signatures() {
        assert_eq!(
            image_kind(&[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0]),
            Some(("png", "image/png"))
        );
        assert_eq!(
            image_kind(&[0xff, 0xd8, 0xff, 0xe0]),
            Some(("jpg", "image/jpeg"))
        );
        assert_eq!(
            image_kind(b"RIFF\0\0\0\0WEBPVP8 "),
            Some(("webp", "image/webp"))
        );
        assert_eq!(image_kind(b"GIF89a"), None);
        assert_eq!(image_kind(b""), None);
    }

    #[test]
    fn wallpaper_names_cannot_escape_the_directory() {
        for name in ["../current.png", "sub/current.png", "current.png/../x.png"] {
            let path = Path::new(name);
            assert!(
                path.components().count() != 1 || !name.starts_with("current."),
                "{name} must be rejected"
            );
        }
        assert_eq!(Path::new("current.png").components().count(), 1);
    }
}
