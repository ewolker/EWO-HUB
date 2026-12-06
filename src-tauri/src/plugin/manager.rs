use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

use crate::core::config::{ConfigStore, ModuleRecord};
use crate::core::error::{AppError, AppResult};
use crate::core::events::{EventBus, HubEvent};
use crate::core::logging::{now_ms, Logger};
use crate::plugin::api::{ModuleInfo, ModuleView, CORE_API_VERSION};
use crate::plugin::catalog::{self, CatalogItem};
use crate::plugin::host::{CallRequest, MetricsSnapshot, ModuleHost};
use crate::plugin::manifest::{read_from_dir, Manifest};
use crate::plugin::package::{self, Package, PackagePreview};
use crate::plugin::permissions::{self, PermissionSet};
use crate::plugin::services::media::MediaService;
use crate::plugin::services::music::MusicService;

/// Event channel used to push module views to the frontend.
pub const MODULE_VIEW_EVENT: &str = "hub://module-view";

/// A module found on disk.
struct DiscoveredModule {
    dir: PathBuf,
    manifest: Manifest,
    issues: Vec<String>,
}

/// Registry, installer and supervisor of all modules.
pub struct PluginManager {
    app: Option<AppHandle>,
    config: Arc<ConfigStore>,
    logger: Arc<Logger>,
    events: EventBus,
    host: Arc<ModuleHost>,
    root: PathBuf,
    metrics: Arc<RwLock<MetricsSnapshot>>,
    music: Arc<MusicService>,
    media: Arc<MediaService>,
    active: Mutex<HashSet<String>>,
    ticker: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
    revision: AtomicU64,
}

impl PluginManager {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        app: AppHandle,
        config: Arc<ConfigStore>,
        logger: Arc<Logger>,
        events: EventBus,
        root: PathBuf,
        state_root: PathBuf,
        metrics: Arc<RwLock<MetricsSnapshot>>,
        music: Arc<MusicService>,
        media: Arc<MediaService>,
    ) -> AppResult<Self> {
        Self::build(
            Some(app),
            config,
            logger,
            events,
            root,
            state_root,
            metrics,
            music,
            media,
        )
    }

    /// Builds a manager without an application handle.
    ///
    /// Used by headless tests and tooling that only needs the registry,
    /// installer and sandbox. Builtin modules are not seeded in this mode.
    #[allow(clippy::too_many_arguments)]
    pub fn headless(
        config: Arc<ConfigStore>,
        logger: Arc<Logger>,
        events: EventBus,
        root: PathBuf,
        state_root: PathBuf,
        metrics: Arc<RwLock<MetricsSnapshot>>,
        music: Arc<MusicService>,
        media: Arc<MediaService>,
    ) -> AppResult<Self> {
        Self::build(
            None, config, logger, events, root, state_root, metrics, music, media,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        app: Option<AppHandle>,
        config: Arc<ConfigStore>,
        logger: Arc<Logger>,
        events: EventBus,
        root: PathBuf,
        state_root: PathBuf,
        metrics: Arc<RwLock<MetricsSnapshot>>,
        music: Arc<MusicService>,
        media: Arc<MediaService>,
    ) -> AppResult<Self> {
        std::fs::create_dir_all(&root)?;
        std::fs::create_dir_all(&state_root)?;

        let host = Arc::new(ModuleHost::new(
            logger.clone(),
            events.clone(),
            state_root,
            metrics.clone(),
            music.clone(),
            media.clone(),
            config.clone(),
        )?);

        Ok(Self {
            app,
            config,
            logger,
            events,
            host,
            root,
            metrics,
            music,
            media,
            active: Mutex::new(HashSet::new()),
            ticker: Mutex::new(None),
            revision: AtomicU64::new(0),
        })
    }

    /// Installs the modules that ship with the application.
    pub fn seed_builtin_modules(self: &Arc<Self>) {
        let Some(app) = self.app.as_ref() else {
            return;
        };
        for candidate in builtin_candidates(app) {
            if !candidate.join("manifest.json").exists() {
                continue;
            }
            match read_from_dir(&candidate) {
                Ok(manifest) => {
                    // A bundled module that is already installed is refreshed
                    // when its manifest differs, so an application update never
                    // leaves an outdated module behind.
                    if let Some(installed) = self.find_module(&manifest.id) {
                        if manifests_match(&installed.dir, &candidate) {
                            break;
                        }
                        self.logger.info(
                            "plugin",
                            format!("refreshing builtin module '{}'", manifest.id),
                        );
                    }
                    match self.install_from_dir(&candidate, true) {
                        Ok(info) => {
                            self.logger
                                .info("plugin", format!("seeded builtin module '{}'", info.id));
                        }
                        Err(err) => {
                            self.logger
                                .warn("plugin", format!("cannot seed builtin module: {err}"));
                        }
                    }
                    break;
                }
                Err(issues) => {
                    self.logger.warn(
                        "plugin",
                        format!("builtin manifest is invalid: {}", issues.join("; ")),
                    );
                }
            }
        }
    }

    /// All modules known to the registry.
    pub fn discover(&self) -> Vec<ModuleInfo> {
        let mut out: Vec<ModuleInfo> = self
            .scan()
            .iter()
            .map(|module| self.module_info(module))
            .collect();
        out.sort_by_key(|module| module.name.to_lowercase());
        out
    }

    /// Catalog of the built-in extension store.
    pub fn catalog(&self) -> Vec<CatalogItem> {
        let installed: HashMap<String, String> = self
            .scan()
            .iter()
            .map(|module| (module.manifest.id.clone(), module.manifest.version.clone()))
            .collect();
        catalog::catalog()
            .into_iter()
            .map(|mut item| {
                if let Some(version) = installed.get(&item.id) {
                    item.status = "installed".to_string();
                    item.version = version.clone();
                }
                item
            })
            .collect()
    }

    /// Installs a module from a local directory.
    pub fn install_from_dir(&self, source: &Path, builtin: bool) -> AppResult<ModuleInfo> {
        let manifest =
            read_from_dir(source).map_err(|issues| AppError::plugin(issues.join("; ")))?;
        self.preflight(&manifest)?;

        let target = self.root.join(&manifest.id);
        // The previous binary must not stay loaded while its files change.
        self.host.evict(&manifest.id);
        if target.exists() {
            std::fs::remove_dir_all(&target)?;
        }
        copy_dir(source, &target)?;

        self.register(&manifest, source.to_string_lossy().to_string(), builtin)
    }

    /// Reads the header of an `.ehub` package without installing it.
    pub fn inspect_package(&self, path: &Path) -> AppResult<PackagePreview> {
        let package = Package::inspect(path)?;
        let installed = self
            .find_module(&package.manifest.id)
            .map(|module| module.manifest.version);
        Ok(package.preview(installed))
    }

    /// Installs a module from an `.ehub` package.
    ///
    /// The archive is extracted into a staging directory inside the module
    /// root, validated again from disk and only then renamed into place. A
    /// failure never leaves a half written module behind.
    pub fn install_package(&self, path: &Path) -> AppResult<ModuleInfo> {
        let package = Package::inspect(path)?;
        let manifest = package.manifest.clone();
        self.preflight(&manifest)?;

        // The previous binary must not stay loaded while its files change.
        self.host.evict(&manifest.id);
        package::install(&package, &self.root)?;

        self.register(&manifest, path.to_string_lossy().to_string(), false)
    }

    /// Checks a manifest against the core before any file is written.
    fn preflight(&self, manifest: &Manifest) -> AppResult<()> {
        if !manifest.is_compatible() {
            return Err(AppError::plugin(format!(
                "module '{}' targets core API {} but this build provides {CORE_API_VERSION}",
                manifest.id, manifest.api_version
            )));
        }
        Ok(())
    }

    /// Stores the registry entry and announces a freshly installed module.
    fn register(
        &self,
        manifest: &Manifest,
        source: String,
        builtin: bool,
    ) -> AppResult<ModuleInfo> {
        let grants = auto_grants(manifest);
        self.config.upsert_module(ModuleRecord {
            id: manifest.id.clone(),
            name: manifest.name.clone(),
            version: manifest.version.clone(),
            source,
            enabled: true,
            installed_at: now_ms().to_string(),
            grants: grants.names(),
            builtin,
        })?;

        self.events.publish(HubEvent::module(
            "module",
            &manifest.id,
            "installed",
            json!({ "name": manifest.name, "version": manifest.version }),
        ));
        self.logger.info(
            "plugin",
            format!("installed module '{}' {}", manifest.id, manifest.version),
        );
        self.refresh_metrics();

        let module = self
            .find_module(&manifest.id)
            .ok_or_else(|| AppError::not_found("module disappeared right after installation"))?;
        Ok(self.module_info(&module))
    }

    /// Removes a module from disk and from the registry.
    pub fn uninstall(&self, id: &str) -> AppResult<()> {
        let module = self
            .find_module(id)
            .ok_or_else(|| AppError::not_found(format!("module '{id}' is not installed")))?;

        self.release_module_resources(&module.manifest, true);
        std::fs::remove_dir_all(&module.dir)?;
        self.config.remove_module(id)?;
        self.host.evict(id);
        self.host.remove_state(id);
        self.active.lock().unwrap().remove(id);

        self.events
            .publish(HubEvent::module("module", id, "uninstalled", json!({})));
        self.logger
            .info("plugin", format!("uninstalled module '{id}'"));
        self.refresh_metrics();
        Ok(())
    }

    /// Stops audio owned by a module and, on uninstall, clears its credential.
    ///
    /// Disabling a module keeps the account: the token belongs to the user,
    /// not to the enabled flag. Uninstalling is the explicit "forget this
    /// module" action, so the stored credential goes with it.
    fn release_module_resources(&self, manifest: &Manifest, wipe_credentials: bool) {
        if wipe_credentials
            && manifest
                .permissions
                .iter()
                .any(|permission| permission == permissions::MUSIC_YANDEX)
        {
            self.music.logout();
            self.logger.info(
                "plugin",
                "cleared the music credential of the removed module",
            );
        }
        if manifest
            .permissions
            .iter()
            .any(|permission| permission == permissions::AUDIO_PLAY)
        {
            self.media.stop_owned_by(&manifest.id);
        }
    }

    /// Enables or disables a module.
    pub fn set_enabled(&self, id: &str, enabled: bool) -> AppResult<ModuleInfo> {
        let module = self
            .find_module(id)
            .ok_or_else(|| AppError::not_found(format!("module '{id}' is not installed")))?;

        let mut record = self
            .config
            .module(id)
            .ok_or_else(|| AppError::not_found("registry entry is missing"))?;
        record.enabled = enabled;
        record.version = module.manifest.version.clone();
        record.name = module.manifest.name.clone();
        self.config.upsert_module(record)?;

        if !enabled {
            self.host.evict(id);
            self.active.lock().unwrap().remove(id);
            self.release_module_resources(&module.manifest, false);
        }

        self.events.publish(HubEvent::module(
            "module",
            id,
            "enabled",
            json!({ "enabled": enabled }),
        ));
        self.refresh_metrics();

        let module = self
            .find_module(id)
            .ok_or_else(|| AppError::not_found("module disappeared"))?;
        Ok(self.module_info(&module))
    }

    /// Grants or revokes a single permission of a module.
    pub fn set_permission(
        &self,
        id: &str,
        permission: &str,
        granted: bool,
    ) -> AppResult<ModuleInfo> {
        if !permissions::is_known(permission) {
            return Err(AppError::permission_denied(format!(
                "permission '{permission}' is unknown to this core build"
            )));
        }
        self.find_module(id)
            .ok_or_else(|| AppError::not_found(format!("module '{id}' is not installed")))?;

        let mut record = self
            .config
            .module(id)
            .ok_or_else(|| AppError::not_found("registry entry is missing"))?;
        record.grants.retain(|item| item != permission);
        if granted {
            record.grants.push(permission.to_string());
        }
        self.config.upsert_module(record)?;

        let grants = self.effective_grants(id);
        self.host.set_grants(id, grants);

        self.events.publish(HubEvent::module(
            "permission",
            id,
            "changed",
            json!({ "permission": permission, "granted": granted }),
        ));
        self.logger.info(
            "plugin",
            format!(
                "permission '{permission}' of module '{id}' was {}",
                if granted { "granted" } else { "revoked" }
            ),
        );

        let module = self
            .find_module(id)
            .ok_or_else(|| AppError::not_found("module disappeared"))?;
        Ok(self.module_info(&module))
    }

    /// Renders the initial view of a module.
    pub fn describe(&self, id: &str) -> AppResult<ModuleView> {
        let module = self.require_enabled(id)?;
        let grants = self.effective_grants(id);
        let wasm_path = module.dir.join(&module.manifest.entry);

        let response = self
            .host
            .call(id, &wasm_path, &grants, &CallRequest::new("describe"))?;

        Ok(ModuleView {
            module_id: id.to_string(),
            revision: self.revision.fetch_add(1, Ordering::Relaxed),
            ui: response.get("ui").cloned().unwrap_or(Value::Null),
        })
    }

    /// Forwards a user interaction to a module and returns the new view.
    pub fn dispatch(&self, id: &str, event: Value) -> AppResult<ModuleView> {
        let module = self.require_enabled(id)?;
        let grants = self.effective_grants(id);
        let wasm_path = module.dir.join(&module.manifest.entry);

        let response =
            self.host
                .call(id, &wasm_path, &grants, &CallRequest::event("event", event))?;

        Ok(ModuleView {
            module_id: id.to_string(),
            revision: self.revision.fetch_add(1, Ordering::Relaxed),
            ui: response.get("ui").cloned().unwrap_or(Value::Null),
        })
    }

    /// Marks a module as visible and starts the tick loop if it asks for it.
    pub fn activate(self: &Arc<Self>, id: &str) -> AppResult<ModuleView> {
        let module = self.require_enabled(id)?;
        self.active.lock().unwrap().insert(id.to_string());

        if module
            .manifest
            .capabilities
            .iter()
            .any(|capability| capability == permissions::CAPABILITY_REALTIME)
        {
            self.ensure_ticker();
        }

        self.describe(id)
    }

    /// Marks a module as hidden.
    pub fn deactivate(&self, id: &str) {
        self.active.lock().unwrap().remove(id);
        if self.active.lock().unwrap().is_empty() {
            self.stop_ticker();
        }
    }

    /// Number of currently active modules.
    #[allow(dead_code)]
    pub fn active_count(&self) -> usize {
        self.active.lock().unwrap().len()
    }

    /// Number of sandbox instances kept in memory.
    pub fn instance_count(&self) -> usize {
        self.host.instance_count()
    }

    /// Number of module calls executed since start-up.
    #[allow(dead_code)]
    pub fn call_count(&self) -> u64 {
        self.metrics.read().unwrap().plugin_calls
    }

    /// Refreshes the counters exposed to modules and to the diagnostics page.
    pub fn refresh_metrics(&self) {
        let modules = self.scan();
        let enabled = modules
            .iter()
            .filter(|module| {
                self.config
                    .module(&module.manifest.id)
                    .map(|record| record.enabled)
                    .unwrap_or(true)
            })
            .count();

        let mut metrics = self.metrics.write().unwrap();
        metrics.modules_installed = modules.len();
        metrics.modules_enabled = enabled;
        metrics.wasm_instances = self.host.instance_count();
        metrics.core_api_version = CORE_API_VERSION.to_string();
    }

    fn scan(&self) -> Vec<DiscoveredModule> {
        let mut out: Vec<DiscoveredModule> = Vec::new();
        let Ok(entries) = std::fs::read_dir(&self.root) else {
            return out;
        };

        for entry in entries.flatten() {
            // A crash during installation can leave `.tmp-*` staging behind.
            // It is never a real module, even if a manifest was extracted into
            // it, so discovery ignores it.
            if entry.file_name().to_string_lossy().starts_with(".tmp-") {
                continue;
            }
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let manifest_path = dir.join("manifest.json");
            if !manifest_path.exists() {
                continue;
            }

            match read_from_dir(&dir) {
                Ok(manifest) => out.push(DiscoveredModule {
                    dir,
                    manifest,
                    issues: Vec::new(),
                }),
                Err(issues) => {
                    // Broken modules stay visible so the user can act on them.
                    match std::fs::read_to_string(&manifest_path)
                        .ok()
                        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    {
                        Some(value) => {
                            let id = value
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown")
                                .to_string();
                            let name = value
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("Unnamed module")
                                .to_string();
                            out.push(DiscoveredModule {
                                dir,
                                manifest: broken_manifest(id, name),
                                issues,
                            });
                        }
                        None => {
                            self.logger.warn(
                                "plugin",
                                format!("module '{}' has an unreadable manifest", dir.display()),
                            );
                        }
                    }
                }
            }
        }
        out
    }

    fn find_module(&self, id: &str) -> Option<DiscoveredModule> {
        self.scan()
            .into_iter()
            .find(|module| module.manifest.id == id)
    }

    fn require_enabled(&self, id: &str) -> AppResult<DiscoveredModule> {
        let module = self
            .find_module(id)
            .ok_or_else(|| AppError::not_found(format!("module '{id}' is not installed")))?;

        if !module.issues.is_empty() {
            return Err(AppError::plugin(format!(
                "module '{id}' has an invalid manifest: {}",
                module.issues.join("; ")
            )));
        }
        if !module.manifest.is_compatible() {
            return Err(AppError::plugin(format!(
                "module '{id}' targets core API {} but this build provides {CORE_API_VERSION}",
                module.manifest.api_version
            )));
        }

        let enabled = self
            .config
            .module(id)
            .map(|record| record.enabled)
            .unwrap_or(true);
        if !enabled {
            return Err(AppError::plugin(format!("module '{id}' is disabled")));
        }

        Ok(module)
    }

    fn effective_grants(&self, id: &str) -> PermissionSet {
        let mut grants = PermissionSet::new();
        grants.insert(permissions::LOG_WRITE);
        if let Some(record) = self.config.module(id) {
            for permission in &record.grants {
                if permissions::is_known(permission) {
                    grants.insert(permission);
                }
            }
        }
        grants
    }

    fn module_info(&self, module: &DiscoveredModule) -> ModuleInfo {
        let record = self.config.module(&module.manifest.id);
        let enabled = record.as_ref().map(|item| item.enabled).unwrap_or(true);
        let grants = self.effective_grants(&module.manifest.id);
        let compatible = module.manifest.is_compatible();

        let (status, detail) = if !module.issues.is_empty() {
            ("invalid", Some(module.issues.join("; ")))
        } else if !compatible {
            (
                "incompatible",
                Some(format!(
                    "targets core API {} but this build provides {CORE_API_VERSION}",
                    module.manifest.api_version
                )),
            )
        } else if !enabled {
            ("disabled", Some("module is disabled".to_string()))
        } else {
            ("active", None)
        };

        ModuleInfo {
            id: module.manifest.id.clone(),
            name: module.manifest.name.clone(),
            version: module.manifest.version.clone(),
            description: module.manifest.description.clone(),
            author: module.manifest.author.clone(),
            installed_at: record
                .as_ref()
                .map(|item| item.installed_at.clone())
                .unwrap_or_default(),
            enabled,
            builtin: record.as_ref().map(|item| item.builtin).unwrap_or(false),
            runtime: module.manifest.runtime.clone(),
            api_version: module.manifest.api_version.clone(),
            core_api_version: CORE_API_VERSION.to_string(),
            compatible,
            status: status.to_string(),
            status_detail: detail,
            issues: module.issues.clone(),
            permissions: permissions::describe(&module.manifest.permissions, &grants),
            capabilities: module.manifest.capabilities.clone(),
            directory: module.dir.to_string_lossy().to_string(),
            manifest_path: module
                .dir
                .join("manifest.json")
                .to_string_lossy()
                .to_string(),
        }
    }

    fn ensure_ticker(self: &Arc<Self>) {
        let mut guard = self.ticker.lock().unwrap();
        if guard.is_some() {
            return;
        }

        let weak = Arc::downgrade(self);
        let handle = tauri::async_runtime::spawn(async move {
            loop {
                let Some(this) = weak.upgrade() else {
                    break;
                };
                let interval = this
                    .config
                    .snapshot()
                    .settings
                    .tick_interval_ms
                    .clamp(250, 10_000);
                tokio::time::sleep(Duration::from_millis(interval)).await;

                let Some(this) = weak.upgrade() else {
                    break;
                };
                let ids: Vec<String> = this.active.lock().unwrap().iter().cloned().collect();
                for id in ids {
                    let Some(module) = this.find_module(&id) else {
                        continue;
                    };
                    if !module
                        .manifest
                        .capabilities
                        .iter()
                        .any(|capability| capability == permissions::CAPABILITY_REALTIME)
                    {
                        continue;
                    }
                    match this.dispatch_tick(&id) {
                        Ok(view) => {
                            if let Some(app) = this.app.as_ref() {
                                let _ = app.emit(MODULE_VIEW_EVENT, view);
                            }
                        }
                        Err(err) => {
                            this.logger
                                .warn("plugin", format!("tick of '{id}' failed: {err}"));
                        }
                    }
                }
            }
        });

        *guard = Some(handle);
    }

    fn stop_ticker(&self) {
        let mut guard = self.ticker.lock().unwrap();
        if let Some(handle) = guard.take() {
            handle.abort();
        }
    }

    fn dispatch_tick(&self, id: &str) -> AppResult<ModuleView> {
        let event = json!({ "type": "tick", "payload": { "now": now_ms() } });
        self.dispatch(id, event)
    }
}

/// Permissions that are granted automatically at install time.
fn auto_grants(manifest: &Manifest) -> PermissionSet {
    let mut grants = PermissionSet::new();
    grants.insert(permissions::LOG_WRITE);
    for permission in &manifest.permissions {
        match permissions::spec(permission) {
            Some(spec) if spec.auto_grant => grants.insert(permission),
            _ => {}
        }
    }
    grants
}

/// Placeholder manifest used for modules with an invalid descriptor.
fn broken_manifest(id: String, name: String) -> Manifest {
    Manifest {
        id,
        name,
        version: "0.0.0".to_string(),
        description: String::new(),
        author: None,
        homepage: None,
        api_version: "0.0.0".to_string(),
        runtime: "wasm".to_string(),
        entry: String::new(),
        icon: None,
        permissions: Vec::new(),
        capabilities: Vec::new(),
    }
}

/// Compares the manifest of an installed module with the bundled one.
fn manifests_match(installed_dir: &Path, source_dir: &Path) -> bool {
    let read = |dir: &Path| std::fs::read(dir.join("manifest.json")).ok();
    match (read(installed_dir), read(source_dir)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

/// Locations that may contain the modules bundled with the application.
fn builtin_candidates(app: &AppHandle) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();

    if let Ok(dir) = app.path().resource_dir() {
        out.push(dir.join("demo"));
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(parent) = exe.parent() {
            out.push(parent.join("demo"));
            // Development layout: <project>/src-tauri/target/<profile> -> <project>/plugins/demo
            out.push(parent.join("../../../plugins/demo"));
        }
    }

    out
}

/// Recursively copies a module directory, skipping build artefacts.
fn copy_dir(source: &Path, target: &Path) -> AppResult<()> {
    std::fs::create_dir_all(target)?;
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "target" || name == ".git" || name == "node_modules" {
            continue;
        }
        let from = entry.path();
        let to = target.join(&name);
        if from.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            std::fs::copy(&from, &to)?;
        }
    }
    Ok(())
}
