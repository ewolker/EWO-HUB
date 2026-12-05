//! Reader and installer for the `.ehub` module package.
//!
//! The container is a ZIP archive with stored (uncompressed) entries. Stored
//! entries are deliberate: the reader is small, the package size stays in the
//! same order as the WebAssembly binary, and there is no decompression bomb to
//! defend against. Every entry is still checked for path traversal, duplicate
//! names, unsupported file types and size limits before anything is written.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::core::error::{AppError, AppResult};
use crate::plugin::manifest::{self, Manifest};

const MAX_PACKAGE_BYTES: u64 = 64 * 1024 * 1024;
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_TOTAL_BYTES: u64 = 48 * 1024 * 1024;
const MAX_ENTRIES: usize = 256;
const MIN_FREE_SPACE: u64 = 8 * 1024 * 1024;

const EOCD_SIGNATURE: u32 = 0x0605_4b50;
const CENTRAL_SIGNATURE: u32 = 0x0201_4b50;
const LOCAL_SIGNATURE: u32 = 0x0403_4b50;

/// Summary shown before a package is installed.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PackagePreview {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: Option<String>,
    pub homepage: Option<String>,
    pub api_version: String,
    pub core_api_version: String,
    pub compatible: bool,
    pub permissions: Vec<String>,
    pub capabilities: Vec<String>,
    pub file_count: usize,
    pub size_bytes: u64,
    pub entry: String,
    pub installed_version: Option<String>,
}

/// Parsed package, kept in memory while it is validated.
pub struct Package {
    pub manifest: Manifest,
    pub file_count: usize,
    pub size_bytes: u64,
    pub files: Vec<ZipEntry>,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct ZipEntry {
    pub name: String,
    pub size: u64,
    pub crc: u32,
    pub local_offset: u64,
    pub directory: bool,
}

impl Package {
    /// Header and manifest, without touching the disk.
    pub fn inspect(path: &Path) -> AppResult<Self> {
        let metadata = std::fs::metadata(path)
            .map_err(|err| AppError::plugin(format!("cannot read the package: {err}")))?;
        if !metadata.is_file() {
            return Err(AppError::plugin("the selected package is not a file"));
        }
        if metadata.len() > MAX_PACKAGE_BYTES {
            return Err(AppError::plugin(format!(
                "the package is larger than the {} MiB limit",
                MAX_PACKAGE_BYTES / 1024 / 1024
            )));
        }
        let bytes = std::fs::read(path)
            .map_err(|err| AppError::plugin(format!("cannot read the package: {err}")))?;
        let files = read_central_directory(&bytes)?;

        let manifest_entry = files
            .iter()
            .find(|entry| entry.name == "manifest.json")
            .ok_or_else(|| AppError::plugin("the package has no manifest.json at its root"))?;
        let manifest_bytes = read_entry(&bytes, manifest_entry)?;
        let raw: Value = serde_json::from_slice(&manifest_bytes)
            .map_err(|err| AppError::plugin(format!("manifest.json is not valid JSON: {err}")))?;
        let manifest =
            Manifest::parse(&raw).map_err(|issues| AppError::plugin(issues.join("; ")))?;

        let names: HashSet<String> = files.iter().map(|entry| entry.name.clone()).collect();
        if !names.contains(&manifest.entry) {
            return Err(AppError::plugin(format!(
                "manifest entry '{}' is missing from the package",
                manifest.entry
            )));
        }
        if let Some(icon) = &manifest.icon {
            if !names.contains(icon) {
                return Err(AppError::plugin(format!(
                    "manifest icon '{icon}' is missing from the package"
                )));
            }
        }

        let size_bytes = files.iter().map(|entry| entry.size).sum();
        Ok(Self {
            manifest,
            file_count: files.iter().filter(|entry| !entry.directory).count(),
            size_bytes,
            files,
            bytes,
        })
    }

    /// Extracts the package into `target`. The caller owns the temporary
    /// directory and is responsible for cleanup and the atomic rename.
    pub fn extract(&self, target: &Path) -> AppResult<()> {
        if let Some(parent) = target.parent() {
            ensure_free_space(parent, self.size_bytes)?;
        }
        std::fs::create_dir_all(target)?;

        let outcome = (|| -> AppResult<()> {
            for entry in &self.files {
                if entry.directory {
                    std::fs::create_dir_all(target.join(&entry.name))?;
                    continue;
                }
                let path = target.join(&entry.name);
                if !path.starts_with(target) {
                    return Err(AppError::plugin(format!(
                        "entry '{}' escapes the installation directory",
                        entry.name
                    )));
                }
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)?;
                }
                let data = read_entry(&self.bytes, entry)?;
                std::fs::write(&path, data)?;
            }
            Ok(())
        })();

        if outcome.is_err() {
            let _ = std::fs::remove_dir_all(target);
        }
        outcome
    }

    pub fn preview(&self, installed_version: Option<String>) -> PackagePreview {
        PackagePreview {
            id: self.manifest.id.clone(),
            name: self.manifest.name.clone(),
            version: self.manifest.version.clone(),
            description: self.manifest.description.clone(),
            author: self.manifest.author.clone(),
            homepage: self.manifest.homepage.clone(),
            api_version: self.manifest.api_version.clone(),
            core_api_version: crate::plugin::api::CORE_API_VERSION.to_string(),
            compatible: self.manifest.is_compatible(),
            permissions: self.manifest.permissions.clone(),
            capabilities: self.manifest.capabilities.clone(),
            file_count: self.file_count,
            size_bytes: self.size_bytes,
            entry: self.manifest.entry.clone(),
            installed_version,
        }
    }
}

/// Extracts a validated package below `root` and atomically moves it into
/// `root/<id>`.
///
/// The archive is unpacked into a staging directory first and read back from
/// disk before the live module directory is touched. A failure leaves the
/// previous installation and no half written module behind.
pub fn install(package: &Package, root: &Path) -> AppResult<Manifest> {
    let manifest = &package.manifest;
    let staging = temporary_directory(root, "pkg");
    let target = root.join(&manifest.id);
    let backup = temporary_directory(root, "old");

    let outcome = (|| -> AppResult<()> {
        package.extract(&staging)?;
        let extracted = manifest::read_from_dir(&staging)
            .map_err(|issues| AppError::plugin(issues.join("; ")))?;
        if extracted.id != manifest.id || extracted.version != manifest.version {
            return Err(AppError::plugin(
                "the extracted manifest does not match the package header",
            ));
        }

        // Move the old version aside, put the new one in place and only then
        // delete the backup. A failed swap restores the previous module.
        if target.exists() {
            std::fs::rename(&target, &backup)?;
        }
        if let Err(err) = std::fs::rename(&staging, &target) {
            if backup.exists() {
                if let Err(restore) = std::fs::rename(&backup, &target) {
                    return Err(AppError::plugin(format!(
                        "cannot move the module into place ({err}); the previous version \
                         stays in '{}': {restore}",
                        backup.display()
                    )));
                }
            }
            return Err(AppError::plugin(format!(
                "cannot move the module into place: {err}"
            )));
        }
        let _ = std::fs::remove_dir_all(&backup);
        Ok(())
    })();

    if outcome.is_err() {
        let _ = std::fs::remove_dir_all(&staging);
        // The backup is dropped only once the new version is in place. If a
        // restore failed, the backup is the last copy of the module and stays.
        if target.exists() {
            let _ = std::fs::remove_dir_all(&backup);
        }
    }
    outcome?;
    Ok(package.manifest.clone())
}

/// Reads the central directory and validates every path and size.
fn read_central_directory(bytes: &[u8]) -> AppResult<Vec<ZipEntry>> {
    let eocd = find_eocd(bytes)
        .ok_or_else(|| AppError::plugin("the file is not a valid .ehub package"))?;
    let disk = u16_at(bytes, eocd + 4).unwrap_or(0);
    let central_disk = u16_at(bytes, eocd + 6).unwrap_or(0);
    if disk != 0 || central_disk != 0 {
        return Err(AppError::plugin("multi-disk archives are not supported"));
    }
    let count = u16_at(bytes, eocd + 10).unwrap_or(0) as usize;
    if count == 0 {
        return Err(AppError::plugin("the package is empty"));
    }
    if count > MAX_ENTRIES {
        return Err(AppError::plugin(format!(
            "the package contains more than {MAX_ENTRIES} entries"
        )));
    }
    let central_size = u32_at(bytes, eocd + 12).unwrap_or(0) as usize;
    let central_offset = u32_at(bytes, eocd + 16).unwrap_or(0) as usize;
    let central_end = central_offset
        .checked_add(central_size)
        .ok_or_else(|| AppError::plugin("the central directory is invalid"))?;
    if central_end > bytes.len() || central_offset >= bytes.len() {
        return Err(AppError::plugin(
            "the central directory is outside the file",
        ));
    }

    let mut out = Vec::with_capacity(count);
    let mut names: HashSet<String> = HashSet::new();
    let mut total: u64 = 0;
    let mut cursor = central_offset;

    for _ in 0..count {
        if u32_at(bytes, cursor) != Some(CENTRAL_SIGNATURE) {
            return Err(AppError::plugin("the central directory is corrupted"));
        }
        let flags = u16_at(bytes, cursor + 8).unwrap_or(0);
        let method = u16_at(bytes, cursor + 10).unwrap_or(0);
        let crc = u32_at(bytes, cursor + 16).unwrap_or(0);
        let compressed = u32_at(bytes, cursor + 20).unwrap_or(0) as u64;
        let size = u32_at(bytes, cursor + 24).unwrap_or(0) as u64;
        let name_len = u16_at(bytes, cursor + 28).unwrap_or(0) as usize;
        let extra_len = u16_at(bytes, cursor + 30).unwrap_or(0) as usize;
        let comment_len = u16_at(bytes, cursor + 32).unwrap_or(0) as usize;
        let external = u32_at(bytes, cursor + 38).unwrap_or(0);
        let local_offset = u32_at(bytes, cursor + 42).unwrap_or(0) as u64;
        let name_start = cursor + 46;
        let name_end = name_start
            .checked_add(name_len)
            .ok_or_else(|| AppError::plugin("the central directory is corrupted"))?;
        if name_end > bytes.len() {
            return Err(AppError::plugin("the central directory is truncated"));
        }
        let name_raw = &bytes[name_start..name_end];
        let name = std::str::from_utf8(name_raw)
            .map_err(|_| AppError::plugin("archive entry names must be UTF-8"))?;
        validate_name(name)?;

        if flags & 0x1 != 0 {
            return Err(AppError::plugin(
                "encrypted archive entries are not supported",
            ));
        }
        if flags & 0x8 != 0 {
            return Err(AppError::plugin("data descriptors are not supported"));
        }
        if method != 0 {
            return Err(AppError::plugin(
                "the package must use stored (uncompressed) entries",
            ));
        }
        if compressed != size {
            return Err(AppError::plugin("the package has an invalid entry size"));
        }
        if external & 0xF000_0000 == 0xA000_0000 {
            return Err(AppError::plugin("symbolic links are not allowed"));
        }
        if size > MAX_FILE_BYTES {
            return Err(AppError::plugin(format!(
                "entry '{}' exceeds the {} MiB file limit",
                name,
                MAX_FILE_BYTES / 1024 / 1024
            )));
        }
        total = total
            .checked_add(size)
            .ok_or_else(|| AppError::plugin("the package is too large"))?;
        if total > MAX_TOTAL_BYTES {
            return Err(AppError::plugin(format!(
                "the package exceeds the {} MiB limit",
                MAX_TOTAL_BYTES / 1024 / 1024
            )));
        }

        let key = name.replace('/', "\\").to_lowercase();
        if !names.insert(key) {
            return Err(AppError::plugin(format!(
                "the package contains a duplicate entry '{name}'"
            )));
        }

        let directory = name.ends_with('/');
        if !directory {
            validate_extension(name)?;
        }

        out.push(ZipEntry {
            name: name.to_string(),
            size,
            crc,
            local_offset,
            directory,
        });

        cursor = name_end
            .checked_add(extra_len)
            .and_then(|value| value.checked_add(comment_len))
            .ok_or_else(|| AppError::plugin("the central directory is corrupted"))?;
        if cursor > central_end {
            return Err(AppError::plugin("the central directory is truncated"));
        }
    }

    if !out.iter().any(|entry| entry.name == "manifest.json") {
        return Err(AppError::plugin(
            "manifest.json must be at the root of the package",
        ));
    }
    Ok(out)
}

/// Reads and verifies one stored entry.
fn read_entry(bytes: &[u8], entry: &ZipEntry) -> AppResult<Vec<u8>> {
    if entry.directory {
        return Ok(Vec::new());
    }
    let offset = entry.local_offset as usize;
    if u32_at(bytes, offset) != Some(LOCAL_SIGNATURE) {
        return Err(AppError::plugin(format!(
            "entry '{}' has an invalid local header",
            entry.name
        )));
    }
    let name_len = u16_at(bytes, offset + 26).unwrap_or(0) as usize;
    let extra_len = u16_at(bytes, offset + 28).unwrap_or(0) as usize;
    let data_start = offset
        .checked_add(30)
        .and_then(|value| value.checked_add(name_len))
        .and_then(|value| value.checked_add(extra_len))
        .ok_or_else(|| AppError::plugin("entry data is outside the archive"))?;
    let data_end = data_start
        .checked_add(entry.size as usize)
        .ok_or_else(|| AppError::plugin("entry data is outside the archive"))?;
    if data_end > bytes.len() {
        return Err(AppError::plugin(format!(
            "entry '{}' is truncated",
            entry.name
        )));
    }
    let data = bytes[data_start..data_end].to_vec();
    if crc32(&data) != entry.crc {
        return Err(AppError::plugin(format!(
            "entry '{}' failed the checksum",
            entry.name
        )));
    }
    Ok(data)
}

fn find_eocd(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 22 {
        return None;
    }
    let start = bytes.len().saturating_sub(22 + 65_535);
    (start..=bytes.len() - 22)
        .rev()
        .find(|offset| u32_at(bytes, *offset) == Some(EOCD_SIGNATURE))
}

fn validate_name(name: &str) -> AppResult<()> {
    if name.is_empty() || name.len() > 240 {
        return Err(AppError::plugin("archive entry names are too long"));
    }
    if name.contains('\0') || name.contains('\\') || name.starts_with('/') {
        return Err(AppError::plugin(format!(
            "entry '{name}' has an unsafe path"
        )));
    }
    if name.len() >= 2 && name.as_bytes()[1] == b':' {
        return Err(AppError::plugin(format!(
            "entry '{name}' has an absolute path"
        )));
    }
    let path = Path::new(name);
    for component in path.components() {
        match component {
            Component::Normal(part) => {
                let text = part.to_string_lossy();
                let trimmed = text.trim_end_matches(['.', ' ']);
                if trimmed.is_empty() || trimmed != text && !text.ends_with('/') {
                    return Err(AppError::plugin(format!(
                        "entry '{name}' has an unsafe path"
                    )));
                }
                if is_reserved(&text) {
                    return Err(AppError::plugin(format!(
                        "entry '{name}' uses a reserved Windows name"
                    )));
                }
            }
            _ => {
                return Err(AppError::plugin(format!(
                    "entry '{name}' has an unsafe path"
                )))
            }
        }
        if component.as_os_str() == ".." {
            return Err(AppError::plugin(format!(
                "entry '{name}' has an unsafe path"
            )));
        }
    }
    Ok(())
}

fn validate_extension(name: &str) -> AppResult<()> {
    let lower = name.to_lowercase();
    if lower.ends_with(".json") || lower.ends_with(".wasm") || lower.ends_with(".md") {
        return Ok(());
    }
    if lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".svg")
        || lower.ends_with(".ico")
        || lower.ends_with(".txt")
    {
        return Ok(());
    }
    Err(AppError::plugin(format!(
        "entry '{name}' has a file type that modules may not ship"
    )))
}

fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_uppercase();
    matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for byte in data {
        crc ^= *byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xedb8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    crc ^ 0xffff_ffff
}

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    let end = offset.checked_add(2)?;
    let slice = bytes.get(offset..end)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    let end = offset.checked_add(4)?;
    let slice = bytes.get(offset..end)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn ensure_free_space(directory: &Path, required: u64) -> AppResult<()> {
    let Some(free) = free_space(directory) else {
        return Ok(());
    };
    if free < required.saturating_add(MIN_FREE_SPACE) {
        return Err(AppError::plugin(
            "there is not enough free disk space to install the module",
        ));
    }
    Ok(())
}

#[cfg(windows)]
fn free_space(directory: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let mut path: Vec<u16> = directory.as_os_str().encode_wide().collect();
    path.push(0);
    let mut available = 0u64;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            path.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        None
    } else {
        Some(available)
    }
}

#[cfg(not(windows))]
fn free_space(_directory: &Path) -> Option<u64> {
    None
}

/// Validates a manifest that was already parsed by the caller.
pub fn validate_manifest(raw: &Value) -> AppResult<Manifest> {
    manifest::Manifest::parse(raw).map_err(|issues| AppError::plugin(issues.join("; ")))
}

/// Builds a unique temporary directory below the module root.
pub fn temporary_directory(root: &Path, label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let pid = std::process::id();
    root.join(format!(".tmp-{label}-{stamp}-{pid}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_parent_traversal() {
        assert!(validate_name("../escape.wasm").is_err());
        assert!(validate_name("bin/../../escape.wasm").is_err());
        assert!(validate_name("/absolute.wasm").is_err());
        assert!(validate_name("C:/absolute.wasm").is_err());
        assert!(validate_name("bin\\escape.wasm").is_err());
        assert!(validate_name("bin/track.wasm").is_ok());
    }

    #[test]
    fn rejects_unexpected_file_types() {
        assert!(validate_extension("bin/music.wasm").is_ok());
        assert!(validate_extension("manifest.json").is_ok());
        assert!(validate_extension("icon.png").is_ok());
        assert!(validate_extension("payload.exe").is_err());
        assert!(validate_extension("ui/index.html").is_err());
        assert!(validate_extension("lib/native.dll").is_err());
    }

    #[test]
    fn crc_matches_known_value() {
        assert_eq!(crc32(b"123456789"), 0xcbf4_3926);
    }

    #[test]
    fn reads_the_packaged_music_module() {
        let artifact = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("artifacts")
            .join("modules")
            .join("yandex.music-0.2.4.ehub");
        if !artifact.exists() {
            eprintln!("the music package is not built, skipping the test");
            return;
        }

        let package = Package::inspect(&artifact).expect("the package is valid");
        assert_eq!(package.manifest.id, "yandex.music");
        assert_eq!(package.manifest.version, "0.2.4");
        assert!(package.manifest.is_compatible());
        let preview = package.preview(None);
        assert!(preview.compatible);
        assert!(
            preview.file_count >= 3,
            "manifest, wasm and README are shipped"
        );
        assert!(preview
            .permissions
            .iter()
            .any(|permission| permission == "music:yandex"));
        assert!(preview
            .permissions
            .iter()
            .any(|permission| permission == "audio:play"));
        assert!(
            package
                .files
                .iter()
                .any(|entry| entry.name == "manifest.json"),
            "the manifest is at the archive root"
        );
        let entry = package
            .files
            .iter()
            .find(|entry| entry.name == package.manifest.entry)
            .expect("the declared entry is present");
        let wasm = read_entry(&package.bytes, entry).expect("the entry checksum matches");
        assert_eq!(&wasm[..4], b"\0asm", "the entry is a WebAssembly binary");

        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or_default();
        let root = std::env::temp_dir().join(format!("project-hub-ehub-{stamp}"));
        std::fs::create_dir_all(&root).expect("scratch root");
        install(&package, &root).expect("the package installs");
        // A second install exercises the upgrade path: the old directory is
        // moved aside and must not survive the swap.
        install(&package, &root).expect("the package upgrades in place");

        let target = root.join("yandex.music");
        assert!(target.join("manifest.json").is_file());
        assert!(target.join(&package.manifest.entry).is_file());
        let installed = manifest::read_from_dir(&target).expect("the installed manifest parses");
        assert_eq!(installed.id, "yandex.music");
        assert_eq!(installed.version, "0.2.4");

        // An uninstall removes the module directory and leaves no staging data.
        std::fs::remove_dir_all(&target).expect("the module uninstalls");
        assert!(!target.exists());
        let leftovers = std::fs::read_dir(&root)
            .expect("scratch root is readable")
            .filter_map(Result::ok)
            .count();
        assert_eq!(leftovers, 0, "no temporary directory is left behind");
        let _ = std::fs::remove_dir_all(&root);
    }
}
