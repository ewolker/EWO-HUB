//! End-to-end test of the `.ehub` lifecycle on a real filesystem.
//!
//! The packaged module is installed through the same registry code the
//! application uses, then removed, and the test asserts that neither the module
//! directory nor its persisted state survives. It also covers the upgrade path:
//! installing over an existing version must not leave a backup behind.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use project_hub_lib::core::config::ConfigStore;
use project_hub_lib::core::events::EventBus;
use project_hub_lib::core::logging::{LogLevel, Logger};
use project_hub_lib::plugin::host::MetricsSnapshot;
use project_hub_lib::plugin::manager::PluginManager;
use project_hub_lib::plugin::services::media::MediaService;
use project_hub_lib::plugin::services::music::MusicService;

/// Locates the packaged music module, skipping the test when it is not built.
fn package_path() -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("artifacts")
        .join("modules")
        .join("yandex.music-0.1.0.ehub");
    path.is_file().then_some(path)
}

fn scratch_dir(name: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    std::env::temp_dir().join(format!("project-hub-{name}-{stamp}"))
}

fn manager(root: &Path) -> PluginManager {
    let bus = EventBus::new();
    let logger =
        Arc::new(Logger::new(&root.join("logs"), LogLevel::Info, 64, bus.clone()).expect("logger"));
    let music = Arc::new(
        MusicService::new(root.join("secrets").join("yandex-music.bin")).expect("music service"),
    );
    let media = Arc::new(MediaService::new(
        bus.clone(),
        music.clone(),
        root.join("media-history.json"),
    ));
    let config = Arc::new(ConfigStore::load(root).expect("config"));
    PluginManager::headless(
        config,
        logger,
        bus,
        root.join("plugins"),
        root.join("state"),
        Arc::new(RwLock::new(MetricsSnapshot::default())),
        music,
        media,
    )
    .expect("manager")
}

#[test]
fn a_package_installs_upgrades_and_uninstalls_cleanly() {
    let Some(package) = package_path() else {
        eprintln!("music package is not built, skipping the test");
        return;
    };

    let root = scratch_dir("ehub-lifecycle");
    let manager = manager(&root);

    let preview = manager
        .inspect_package(&package)
        .expect("the package reads");
    assert_eq!(preview.id, "yandex.music");
    assert!(preview.compatible);
    assert!(preview
        .permissions
        .iter()
        .any(|name| name == "music:yandex"));
    assert!(preview.permissions.iter().any(|name| name == "audio:play"));

    let installed = manager
        .install_package(&package)
        .expect("the package installs");
    assert_eq!(installed.id, "yandex.music");
    assert!(installed.enabled);

    let module_dir = root.join("plugins").join("yandex.music");
    assert!(module_dir.join("manifest.json").is_file());
    assert!(module_dir.join("bin").join("yandex-music.wasm").is_file());
    assert!(
        manager
            .discover()
            .iter()
            .any(|module| module.id == "yandex.music"),
        "the installed module appears in the registry"
    );

    // Reinstall exercises the upgrade swap: the old directory is moved aside
    // and must not survive next to the new one.
    manager
        .install_package(&package)
        .expect("the package upgrades in place");
    let leftovers = std::fs::read_dir(root.join("plugins"))
        .expect("module root is readable")
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name() != "yandex.music")
        .count();
    assert_eq!(
        leftovers, 0,
        "no staging or backup directory is left behind"
    );

    // A persisted state file stands in for a used module and must be removed
    // together with the module itself.
    let state_file = root.join("state").join("yandex.music.json");
    std::fs::write(&state_file, "{\"query\":\"muse\"}").expect("state is written");

    manager
        .uninstall("yandex.music")
        .expect("the module uninstalls");
    assert!(!module_dir.exists(), "the module directory is gone");
    assert!(!state_file.exists(), "the module state is gone");
    assert!(
        !manager
            .discover()
            .iter()
            .any(|module| module.id == "yandex.music"),
        "the module no longer appears in the registry"
    );

    let _ = std::fs::remove_dir_all(&root);
}
