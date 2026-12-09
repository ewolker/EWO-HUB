//! Small atomic JSON store shared by the local library, its roots and its
//! playlists.
//!
//! The data belongs to the listener: a damaged file is moved aside instead of
//! being silently overwritten, and a successfully written file is replaced in
//! one rename so a crash never leaves a half-written document.

use std::path::Path;

use serde::de::DeserializeOwned;
use serde::Serialize;

use super::music::ServiceError;

/// Writes a JSON document through a temporary file next to the target.
pub fn save<T: Serialize>(path: &Path, value: &T, what: &str) -> Result<(), ServiceError> {
    let data = serde_json::to_vec_pretty(value)
        .map_err(|err| ServiceError::new("internal", format!("cannot serialize {what}: {err}")))?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, data)
        .map_err(|err| ServiceError::new("io", format!("cannot write {what}: {err}")))?;
    if let Err(err) = std::fs::rename(&temp, path) {
        let _ = std::fs::remove_file(&temp);
        return Err(ServiceError::new(
            "io",
            format!("cannot replace {what}: {err}"),
        ));
    }
    Ok(())
}

/// Reads a JSON document. A damaged file is renamed next to the original and
/// the caller starts from its default state; the bytes are never discarded.
pub fn load<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, String> {
    match std::fs::read(path) {
        Ok(raw) => match serde_json::from_slice::<T>(&raw) {
            Ok(value) => Ok(Some(value)),
            Err(_) => {
                quarantine(path);
                Ok(None)
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.to_string()),
    }
}

fn quarantine(path: &Path) {
    let broken = path.with_extension("corrupt.json");
    if std::fs::rename(path, &broken).is_ok() {
        return;
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_millis())
        .unwrap_or_default();
    let alternative = path.with_extension(format!("corrupt-{stamp}.json"));
    let _ = std::fs::rename(path, alternative);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default();
        let dir = std::env::temp_dir().join(format!("project-hub-store-{name}-{stamp}"));
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir.join("data.json")
    }

    #[test]
    fn a_document_round_trips() {
        let path = temp_file("round-trip");
        save(&path, &vec!["a", "b"], "test store").expect("save");
        let loaded: Option<Vec<String>> = load(&path).expect("load");
        assert_eq!(loaded, Some(vec!["a".to_string(), "b".to_string()]));
    }

    #[test]
    fn a_broken_document_is_kept_as_a_corrupt_copy() {
        let path = temp_file("corrupt");
        std::fs::write(&path, b"{not json").expect("write");
        let loaded: Option<Vec<String>> = load(&path).expect("load");
        assert!(loaded.is_none());
        assert!(!path.exists());
        assert!(path.with_extension("corrupt.json").exists());
    }
}
