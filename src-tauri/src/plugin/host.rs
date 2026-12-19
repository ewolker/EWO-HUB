use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use serde_json::{json, Map, Value};
use wasmtime::{Caller, Config, Engine, Extern, Linker, Memory, Module, Store, Val};

use crate::core::config::ConfigStore;
use crate::core::error::{AppError, AppResult};
use crate::core::events::{EventBus, HubEvent};
use crate::core::logging::{now_ms, Logger};
use crate::plugin::api::CORE_API_VERSION;
use crate::plugin::permissions::{self, PermissionSet};
use crate::plugin::services::media::{
    default_source, MediaService, MediaState, MediaTrack, StepReason,
};
use crate::plugin::services::mix::MIX_STATION;
use crate::plugin::services::music::MusicService;
use crate::plugin::services::source::{LOCAL_SOURCE, YANDEX_SOURCE};
use crate::plugin::services::track::TrackKey;

/// Fuel budget granted to a single plugin call.
///
/// The budget keeps a misbehaving module from blocking the host forever:
/// running out of fuel aborts the call with a trap.
const FUEL_PER_CALL: u64 = 2_000_000_000;

/// Counters handed to modules through `host_call("metrics")`.
#[derive(Debug, Clone, Default)]
pub struct MetricsSnapshot {
    pub rss_bytes: u64,
    pub uptime_ms: u64,
    pub startup_ms: u64,
    pub modules_installed: usize,
    pub modules_enabled: usize,
    pub wasm_instances: usize,
    pub plugin_calls: u64,
    pub core_api_version: String,
    /// Time from the start of the webview to the first rendered frame.
    pub first_paint_ms: Option<f64>,
}

/// Data owned by a sandboxed module instance.
pub struct HostState {
    pub module_id: String,
    pub logger: Arc<Logger>,
    pub events: EventBus,
    pub state: Mutex<Map<String, Value>>,
    pub state_path: PathBuf,
    pub grants: PermissionSet,
    pub metrics: Arc<RwLock<MetricsSnapshot>>,
    pub config: Arc<ConfigStore>,
}

/// A request that is handed to a module.
#[derive(Debug, Clone)]
pub struct CallRequest {
    pub op: String,
    pub event: Option<Value>,
    pub args: Value,
}

impl CallRequest {
    pub fn new(op: &str) -> Self {
        Self {
            op: op.to_string(),
            event: None,
            args: Value::Null,
        }
    }

    pub fn event(op: &str, event: Value) -> Self {
        Self {
            op: op.to_string(),
            event: Some(event),
            args: Value::Null,
        }
    }
}

/// True for a keystroke event whose state does not need an immediate disk write.
fn is_transient_request(request: &CallRequest) -> bool {
    request
        .event
        .as_ref()
        .and_then(|event| event.get("type"))
        .and_then(Value::as_str)
        == Some("input")
}

/// A loaded sandbox instance.
struct LoadedModule {
    store: Store<HostState>,
    instance: wasmtime::Instance,
    memory: Memory,
    revision: u64,
}

/// Host side of the WASM sandbox.
///
/// Modules are compiled on demand and kept in memory until the core evicts
/// them, which keeps the cold start path free of any plugin work.
pub struct ModuleHost {
    /// The Cranelift engine is created on the first module call: compiling the
    /// compiler itself costs about a second and must not delay the start-up.
    engine: Mutex<Option<Engine>>,
    instances: Mutex<HashMap<String, LoadedModule>>,
    logger: Arc<Logger>,
    events: EventBus,
    state_root: PathBuf,
    metrics: Arc<RwLock<MetricsSnapshot>>,
    music: Arc<MusicService>,
    media: Arc<MediaService>,
    config: Arc<ConfigStore>,
}

impl ModuleHost {
    pub fn new(
        logger: Arc<Logger>,
        events: EventBus,
        state_root: PathBuf,
        metrics: Arc<RwLock<MetricsSnapshot>>,
        music: Arc<MusicService>,
        media: Arc<MediaService>,
        config: Arc<ConfigStore>,
    ) -> AppResult<Self> {
        Ok(Self {
            engine: Mutex::new(None),
            instances: Mutex::new(HashMap::new()),
            logger,
            events,
            state_root,
            metrics,
            music,
            media,
            config,
        })
    }

    /// Returns the shared engine, creating it on the first call.
    fn engine(&self) -> AppResult<Engine> {
        let mut guard = self.engine.lock().unwrap();
        if let Some(engine) = guard.as_ref() {
            return Ok(engine.clone());
        }
        let mut config = Config::new();
        config.cranelift_opt_level(wasmtime::OptLevel::Speed);
        config.consume_fuel(true);
        let engine = Engine::new(&config)?;
        *guard = Some(engine.clone());
        Ok(engine)
    }

    /// Number of sandbox instances currently held in memory.
    pub fn instance_count(&self) -> usize {
        self.instances.lock().unwrap().len()
    }

    /// Drops a sandbox instance; the next call loads it again.
    pub fn evict(&self, id: &str) {
        self.instances.lock().unwrap().remove(id);
    }

    /// Removes the persisted state of an uninstalled module.
    pub fn remove_state(&self, id: &str) {
        let path = self.state_path(id);
        let _ = std::fs::remove_file(path);
    }

    /// Updates the permission set of an already loaded instance.
    pub fn set_grants(&self, id: &str, grants: PermissionSet) {
        let mut guard = self.instances.lock().unwrap();
        if let Some(loaded) = guard.get_mut(id) {
            loaded.store.data_mut().grants = grants;
        }
    }

    /// Executes one call inside the sandbox of `id`.
    pub fn call(
        &self,
        id: &str,
        wasm_path: &Path,
        grants: &PermissionSet,
        request: &CallRequest,
    ) -> AppResult<Value> {
        let mut guard = self.instances.lock().unwrap();
        if !guard.contains_key(id) {
            let loaded = self.instantiate(id, wasm_path, grants)?;
            guard.insert(id.to_string(), loaded);
        }

        let outcome = {
            let loaded = guard.get_mut(id).expect("sandbox instance present");
            let _ = loaded.store.set_fuel(FUEL_PER_CALL);
            loaded.invoke(request)
        };

        match outcome {
            Ok(value) => Ok(value),
            Err(err) => {
                // A trapped instance may keep inconsistent state, so the
                // sandbox is dropped and rebuilt on the next call.
                guard.remove(id);
                Err(err)
            }
        }
    }

    fn instantiate(
        &self,
        id: &str,
        wasm_path: &Path,
        grants: &PermissionSet,
    ) -> AppResult<LoadedModule> {
        let bytes = std::fs::read(wasm_path).map_err(|err| {
            AppError::wasm(format!(
                "cannot read module binary {}: {err}",
                wasm_path.display()
            ))
        })?;

        let engine = self.engine()?;
        let module = Module::from_binary(&engine, &bytes)
            .map_err(|err| AppError::wasm(format!("cannot compile module '{id}': {err}")))?;

        let host_state = HostState {
            module_id: id.to_string(),
            logger: self.logger.clone(),
            events: self.events.clone(),
            state: Mutex::new(self.load_state(id)),
            state_path: self.state_path(id),
            grants: grants.clone(),
            metrics: self.metrics.clone(),
            config: self.config.clone(),
        };

        let mut store = Store::new(&engine, host_state);
        // The fuel budget has to be granted before the instance starts,
        // otherwise the module traps during instantiation.
        let _ = store.set_fuel(FUEL_PER_CALL);
        let mut linker = Linker::new(&engine);
        define_host_api(&mut linker, self.music.clone(), self.media.clone())?;

        let instance = linker
            .instantiate(&mut store, &module)
            .map_err(|err| AppError::wasm(format!("cannot instantiate module '{id}': {err}")))?;

        let memory = instance.get_memory(&mut store, "memory").ok_or_else(|| {
            AppError::wasm(format!("module '{id}' does not export a linear memory"))
        })?;

        Ok(LoadedModule {
            store,
            instance,
            memory,
            revision: 0,
        })
    }

    fn state_path(&self, id: &str) -> PathBuf {
        self.state_root.join(format!("{id}.json"))
    }

    fn load_state(&self, id: &str) -> Map<String, Value> {
        let path = self.state_path(id);
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Map<String, Value>>(&raw).ok())
            .unwrap_or_default()
    }
}

impl LoadedModule {
    fn invoke(&mut self, request: &CallRequest) -> AppResult<Value> {
        let envelope = self.build_envelope(request);
        let payload = serde_json::to_vec(&envelope)?;
        let len = payload.len() as i32;

        let ptr = self.alloc(len)?;
        self.memory
            .write(&mut self.store, ptr as usize, &payload)
            .map_err(|err| AppError::wasm(format!("cannot write into module memory: {err}")))?;

        let mut results = [Val::I64(0)];
        self.call_export("hub_call", &[Val::I32(ptr), Val::I32(len)], &mut results)?;

        let packed = results[0].i64().unwrap_or_default() as u64;
        let out_ptr = (packed >> 32) as usize;
        let out_len = (packed & 0xffff_ffff) as usize;

        let response = {
            let data = self.memory.data(&self.store);
            let end = out_ptr.saturating_add(out_len);
            if out_ptr > data.len() || end > data.len() {
                return Err(AppError::wasm(
                    "module returned a buffer outside of its linear memory",
                ));
            }
            data[out_ptr..end].to_vec()
        };

        self.free(ptr, len);
        self.free(out_ptr as i32, out_len as i32);

        let value: Value = serde_json::from_slice(&response).map_err(|err| {
            AppError::wasm(format!("module returned an invalid JSON document: {err}"))
        })?;

        self.apply_state(&value, !is_transient_request(request));
        self.revision += 1;
        Ok(value)
    }

    fn build_envelope(&self, request: &CallRequest) -> Value {
        let data = self.store.data();
        let grants = data.grants.clone();
        let visible_state = if grants.contains(permissions::STATE_READ) {
            Value::Object(data.state.lock().unwrap().clone())
        } else {
            Value::Object(Map::new())
        };

        json!({
            "op": request.op,
            "now": now_ms(),
            "event": request.event,
            "args": request.args,
            "state": visible_state,
            "permissions": grants.names(),
            "locale": data.config.snapshot().settings.locale,
            "core": { "apiVersion": CORE_API_VERSION },
        })
    }

    /// Keeps the state a module returned, if the module may write state.
    ///
    /// `persist` is false for input events: a keystroke updates the state in
    /// memory, but the file is written by the next non-input call. Otherwise a
    /// large catalog cache would be rewritten for every typed character.
    fn apply_state(&mut self, response: &Value, persist: bool) {
        let Some(new_state) = response.get("state").and_then(|value| value.as_object()) else {
            return;
        };

        if !self.store.data().grants.contains(permissions::STATE_WRITE) {
            let module_id = self.store.data().module_id.clone();
            self.store.data().logger.warn(
                &format!("plugin:{module_id}"),
                "returned state was discarded: permission 'state:write' is not granted",
            );
            return;
        }

        {
            let mut guard = self.store.data_mut().state.lock().unwrap();
            *guard = new_state.clone();
        }
        if persist {
            self.persist_state(new_state);
        }
    }

    fn persist_state(&self, state: &Map<String, Value>) {
        let path = self.store.data().state_path.clone();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(data) = serde_json::to_vec_pretty(state) {
            let tmp = path.with_extension("json.tmp");
            if std::fs::write(&tmp, data).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
    }

    fn alloc(&mut self, len: i32) -> AppResult<i32> {
        let mut results = [Val::I32(0)];
        self.call_export("hub_alloc", &[Val::I32(len)], &mut results)?;
        results[0]
            .i32()
            .ok_or_else(|| AppError::wasm("hub_alloc did not return a pointer"))
    }

    fn free(&mut self, ptr: i32, len: i32) {
        if self.instance_has_export("hub_free") {
            let mut results = [Val::I32(0)];
            let _ = self.call_export("hub_free", &[Val::I32(ptr), Val::I32(len)], &mut results);
        }
    }

    fn instance_has_export(&mut self, name: &str) -> bool {
        self.instance.get_func(&mut self.store, name).is_some()
    }

    fn call_export(&mut self, name: &str, args: &[Val], results: &mut [Val]) -> AppResult<()> {
        let func = self
            .instance
            .get_func(&mut self.store, name)
            .ok_or_else(|| AppError::wasm(format!("module does not export '{name}'")))?;
        func.call(&mut self.store, args, results)
            .map_err(|err| AppError::wasm(format!("call to '{name}' failed: {err}")))
    }
}

impl From<wasmtime::Error> for AppError {
    fn from(value: wasmtime::Error) -> Self {
        AppError::Wasm(value.to_string())
    }
}

/// Registers the host functions a module may import.
fn define_host_api(
    linker: &mut Linker<HostState>,
    music: Arc<MusicService>,
    media: Arc<MediaService>,
) -> AppResult<()> {
    // The host functions live in the default "env" namespace, which is what
    // plain extern "C" declarations of a Rust module resolve to.
    linker.func_wrap(
        "env",
        "hub_log",
        |mut caller: Caller<'_, HostState>, ptr: i32, len: i32| {
            let text = String::from_utf8_lossy(&read_memory(&mut caller, ptr, len)).into_owned();
            let target = format!("plugin:{}", caller.data().module_id);
            caller.data().logger.info(&target, text);
        },
    )?;

    linker.func_wrap(
        "env",
        "hub_emit",
        |mut caller: Caller<'_, HostState>, ptr: i32, len: i32| {
            let bytes = read_memory(&mut caller, ptr, len);
            let payload: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);

            let (module_id, allowed) = {
                let state = caller.data();
                (
                    state.module_id.clone(),
                    state.grants.contains(permissions::EMIT_EVENTS),
                )
            };

            if !allowed {
                let target = format!("plugin:{module_id}");
                caller.data().logger.warn(
                    &target,
                    "emit() rejected: permission 'events:emit' is not granted",
                );
                return;
            }

            caller
                .data()
                .events
                .publish(HubEvent::module("plugin", &module_id, "emit", payload));
        },
    )?;

    linker.func_wrap(
        "env",
        "hub_host_call",
        move |mut caller: Caller<'_, HostState>,
              kind_ptr: i32,
              kind_len: i32,
              out_ptr: i32,
              out_cap: i32|
              -> i32 {
            let kind =
                String::from_utf8_lossy(&read_memory(&mut caller, kind_ptr, kind_len)).into_owned();

            let (module_id, grants, metrics) = {
                let state = caller.data();
                (
                    state.module_id.clone(),
                    state.grants.clone(),
                    state.metrics.clone(),
                )
            };

            let payload = match parse_host_request(&kind) {
                HostRequest::Metrics => metrics_payload(&metrics, &grants),
                HostRequest::Service { service, op, args } => match service.as_str() {
                    "music" => {
                        if !grants.contains(permissions::MUSIC_YANDEX) {
                            Err(-2)
                        } else {
                            match music.handle(&op, &args) {
                                Ok(data) => Ok(json!({ "ok": true, "data": data })),
                                Err(err) => Ok(json!({
                                    "ok": false,
                                    "code": err.code,
                                    "error": err.message,
                                })),
                            }
                        }
                    }
                    "media" => {
                        if !grants.contains(permissions::AUDIO_PLAY)
                            || (matches!(
                                op.as_str(),
                                "mixStart" | "trackWaveStart" | "trackWaveRestart" | "likeTrack"
                            ) && !grants.contains(permissions::MUSIC_YANDEX))
                        {
                            Err(-2)
                        } else if op == "historyPage" {
                            match media.history_page(&module_id, &args) {
                                Ok(data) => Ok(json!({ "ok": true, "data": data })),
                                Err(err) => Ok(json!({
                                    "ok": false,
                                    "code": err.code,
                                    "error": err.message,
                                })),
                            }
                        } else {
                            media_call(&media, &module_id, &op, &args)
                                .map(|data| json!({ "ok": true, "data": data }))
                        }
                    }
                    _ => Err(-1),
                },
                HostRequest::Invalid => Err(-1),
            };

            let bytes = match encode_response(payload, out_cap) {
                Ok(bytes) => bytes,
                Err(code) => return code,
            };
            if out_ptr < 0 {
                return -1;
            }

            let Some(memory) = caller.get_export("memory").and_then(Extern::into_memory) else {
                return -3;
            };
            if memory
                .write(&mut caller, out_ptr.max(0) as usize, &bytes)
                .is_err()
            {
                return -5;
            }
            bytes.len() as i32
        },
    )?;

    Ok(())
}

/// Classifies the JSON envelope a module passes to `hub_host_call`.
#[derive(Debug, PartialEq)]
enum HostRequest {
    Metrics,
    Service {
        service: String,
        op: String,
        args: Value,
    },
    Invalid,
}

fn parse_host_request(kind: &str) -> HostRequest {
    if kind == "metrics" {
        return HostRequest::Metrics;
    }
    let Ok(request) = serde_json::from_str::<Value>(kind) else {
        return HostRequest::Invalid;
    };
    let Some(service) = request.get("service").and_then(Value::as_str) else {
        return HostRequest::Invalid;
    };
    HostRequest::Service {
        service: service.to_string(),
        op: request
            .get("op")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        args: request.get("args").cloned().unwrap_or(Value::Null),
    }
}

/// Serializes a host answer and checks the module buffer before anything is
/// written. A response that does not fit is reported as `-4` and never leaves
/// a truncated JSON document in the module memory.
fn encode_response(payload: Result<Value, i32>, out_cap: i32) -> Result<Vec<u8>, i32> {
    let value = payload?;
    let bytes = serde_json::to_vec(&value).map_err(|_| -6)?;
    if bytes.len() > out_cap.max(0) as usize {
        return Err(-4);
    }
    Ok(bytes)
}

/// Handles the `media` host service exposed to modules with `audio:play`.
fn media_call(
    media: &Arc<MediaService>,
    module_id: &str,
    op: &str,
    args: &Value,
) -> Result<Value, i32> {
    match op {
        "play" => {
            let track: MediaTrack =
                serde_json::from_value(args.get("track").cloned().unwrap_or(Value::Null))
                    .map_err(|_| -1)?;
            let queue: Vec<MediaTrack> =
                serde_json::from_value(args.get("queue").cloned().unwrap_or(Value::Null))
                    .unwrap_or_default();
            let index = args.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
            // A radio session passes its station and the current batch marker,
            // so the host can continue the queue and report feedback itself.
            let station = args
                .get("station")
                .and_then(Value::as_str)
                .map(str::to_string);
            let batch_id = args
                .get("batchId")
                .and_then(Value::as_str)
                .map(str::to_string);
            if station.as_deref() == Some(MIX_STATION) {
                return Err(-1);
            }
            media_view(media.play(module_id, track, queue, index, station, batch_id))
        }
        "feedback" => {
            if media.owner().as_deref() != Some(module_id) {
                return Err(-2);
            }
            let kind = args.get("kind").and_then(Value::as_str).unwrap_or("");
            if !matches!(kind, "like" | "dislike") {
                return Err(-1);
            }
            let played_seconds = args.get("playedSeconds").and_then(Value::as_i64);
            media_view(media.feedback(kind, played_seconds))
        }
        "mixStart" if module_id == "yandex.music" => media_view(media.start_mix(module_id)),
        "trackWaveStart" if module_id == "yandex.music" => {
            let seed: MediaTrack =
                serde_json::from_value(args.get("track").cloned().ok_or(-1)?).map_err(|_| -1)?;
            if !seed.can_seed_mix() {
                return Err(-1);
            }
            media_view(media.start_track_wave(seed))
        }
        "trackWaveRestart"
            if module_id == "yandex.music" && media.owner().as_deref() == Some(module_id) =>
        {
            let state = media.snapshot();
            if let Some(artist) = state.wave_artist {
                media_view(media.start_artist_wave(artist))
            } else {
                media_view(media.start_track_wave(state.wave_seed.ok_or(-1)?))
            }
        }
        "queueDislike" => {
            if media.owner().as_deref() != Some(module_id) {
                return Err(-2);
            }
            let source = args.get("source").and_then(Value::as_str).ok_or(-1)?;
            let id = args.get("trackId").and_then(Value::as_str).ok_or(-1)?;
            let key = TrackKey::new(source, id);
            let disliked = args.get("disliked").and_then(Value::as_bool).ok_or(-1)?;
            media_view(if disliked {
                media.dislike_key(&key, None)
            } else {
                media.undo_dislike_key(Some(&key))
            })
        }
        "mixUndo" => {
            if media.owner().as_deref() != Some(module_id) {
                return Err(-2);
            }
            media_view(media.undo_dislike())
        }
        "likeTrack" => {
            if media.owner().as_deref() != Some(module_id) {
                return Err(-2);
            }
            let track_id = args
                .get("trackId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if track_id.is_empty() {
                return Err(-1);
            }
            let source = args
                .get("source")
                .and_then(Value::as_str)
                .unwrap_or(YANDEX_SOURCE);
            let liked = args.get("liked").and_then(Value::as_bool).unwrap_or(false);
            media_view(media.set_liked_key(&TrackKey::new(source, track_id), liked))
        }
        "jump" => {
            if media.owner().as_deref() != Some(module_id) {
                return Err(-2);
            }
            let index = args
                .get("index")
                .and_then(Value::as_u64)
                .and_then(|index| usize::try_from(index).ok())
                .ok_or(-1)?;
            let state = media.snapshot();
            if state.station.as_deref() != Some(MIX_STATION)
                || !state.queue.get(index).is_some_and(|track| {
                    args.get("trackId").and_then(Value::as_str) == Some(track.id.as_str())
                        && args.get("source").and_then(Value::as_str) == Some(track.source.as_str())
                })
            {
                return Err(-1);
            }
            media_view(media.jump(index))
        }
        "next" => {
            if media.owner().as_deref() != Some(module_id) {
                return Err(-2);
            }
            media_view(media.step(1, StepReason::User, None))
        }
        "like" => {
            if media.owner().as_deref() != Some(module_id) {
                return Err(-2);
            }
            media_view(media.toggle_like())
        }
        "setLiked" => {
            if media.owner().as_deref() != Some(module_id) {
                return Err(-2);
            }
            let track_id = args
                .get("trackId")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if track_id.is_empty() {
                return Err(-1);
            }
            let liked = args.get("liked").and_then(Value::as_bool).unwrap_or(false);
            // A module may pass the source explicitly. Old modules send only
            // the identifier; the current track's source is used when it
            // matches, otherwise the field is treated as legacy Yandex data.
            let source = args
                .get("source")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| {
                    media
                        .snapshot()
                        .track
                        .filter(|track| track.id == track_id)
                        .map(|track| track.source)
                        .unwrap_or_else(default_source)
                });
            let key = TrackKey::new(source, track_id);
            media_view(media.set_liked(&key, liked))
        }
        "history" => Ok(json!(media.history_for(module_id))),
        "state" => media_view(media.snapshot()),
        "setPlaying" => {
            if media.owner().as_deref() != Some(module_id) {
                return Err(-2);
            }
            let playing = args
                .get("playing")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            media_view(media.set_playing(playing))
        }
        "stop" => {
            if media.owner().as_deref() != Some(module_id) {
                return Err(-2);
            }
            media_view(media.stop())
        }
        _ => Err(-1),
    }
}

/// Serialized player state with the signed stream link removed.
///
/// A module sees which track plays and whether it is a preview, but the URL
/// stays inside the host: the interface receives it through a separate IPC
/// command that is not reachable from the sandbox. The artwork URL of a local
/// file is removed as well, because it is an encoded file-system path that no
/// sandboxed module has any use for.
fn media_view(mut state: MediaState) -> Result<Value, i32> {
    let queue_offset = if state.station.as_deref() == Some(MIX_STATION) {
        let offset = state.index.saturating_sub(3);
        state.queue = state.queue.into_iter().skip(offset).take(14).collect();
        Some(offset)
    } else {
        None
    };
    let mut value = serde_json::to_value(state).map_err(|_| -6)?;
    if let Some(object) = value.as_object_mut() {
        object.remove("url");
        if let Some(offset) = queue_offset {
            object.insert("queueOffset".into(), json!(offset));
        }
        for field in ["track", "lastDislike", "waveSeed"] {
            if let Some(track) = object.get_mut(field) {
                hide_local_cover(track);
            }
        }
        if let Some(queue) = object.get_mut("queue").and_then(Value::as_array_mut) {
            for item in queue {
                hide_local_cover(item);
            }
        }
    }
    Ok(value)
}

fn hide_local_cover(track: &mut Value) {
    let Some(object) = track.as_object_mut() else {
        return;
    };
    if object.get("source").and_then(Value::as_str) == Some(LOCAL_SOURCE) {
        object.remove("coverUrl");
    }
}

/// Payload of the built-in `metrics` service.
fn metrics_payload(
    metrics: &Arc<RwLock<MetricsSnapshot>>,
    grants: &PermissionSet,
) -> Result<Value, i32> {
    if !grants.contains(permissions::HOST_METRICS) {
        return Err(-2);
    }
    let snapshot = metrics.read().map_err(|_| -6)?.clone();
    Ok(json!({
        "rssBytes": snapshot.rss_bytes,
        "uptimeMs": snapshot.uptime_ms,
        "startupMs": snapshot.startup_ms,
        "modulesInstalled": snapshot.modules_installed,
        "modulesEnabled": snapshot.modules_enabled,
        "wasmInstances": snapshot.wasm_instances,
        "pluginCalls": snapshot.plugin_calls,
        "coreApiVersion": snapshot.core_api_version,
    }))
}

/// Reads a byte range out of the module's linear memory.
fn read_memory(caller: &mut Caller<'_, HostState>, ptr: i32, len: i32) -> Vec<u8> {
    let Some(memory) = caller.get_export("memory").and_then(Extern::into_memory) else {
        return Vec::new();
    };
    let data = memory.data(caller);
    let start = ptr.max(0) as usize;
    let length = len.max(0) as usize;
    if start >= data.len() {
        return Vec::new();
    }
    let end = start.saturating_add(length).min(data.len());
    data[start..end].to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encoded_len(value: &Value) -> usize {
        serde_json::to_vec(value)
            .expect("test value serializes")
            .len()
    }

    #[test]
    fn a_normal_response_fits_the_buffer() {
        let value = json!({ "ok": true, "data": { "trackId": "1" } });
        let bytes = encode_response(Ok(value.clone()), 1024).expect("the response fits");
        assert_eq!(bytes, serde_json::to_vec(&value).expect("serialize"));
    }

    #[test]
    fn a_response_exactly_at_the_boundary_fits() {
        let value = json!({ "ok": true, "data": "x".repeat(64) });
        let len = encoded_len(&value) as i32;
        let bytes = encode_response(Ok(value), len).expect("exact boundary is allowed");
        assert_eq!(bytes.len() as i32, len);
    }

    #[test]
    fn a_response_one_byte_over_the_boundary_is_rejected() {
        let value = json!({ "ok": true, "data": "x".repeat(64) });
        let len = encoded_len(&value) as i32;
        assert_eq!(encode_response(Ok(value), len - 1), Err(-4));
    }

    #[test]
    fn a_response_larger_than_256_kib_is_rejected() {
        let value = json!({ "ok": true, "data": "x".repeat(300 * 1024) });
        assert_eq!(encode_response(Ok(value), 256 * 1024), Err(-4));
    }

    #[test]
    fn an_invalid_capacity_is_rejected_instead_of_writing() {
        assert_eq!(
            encode_response(Ok(json!({ "ok": true })), 0),
            Err(-4),
            "zero capacity cannot hold a JSON object"
        );
        assert_eq!(
            encode_response(Ok(json!({ "ok": true })), -1),
            Err(-4),
            "a negative capacity is never treated as unlimited"
        );
    }

    #[test]
    fn a_large_response_does_not_break_the_next_call() {
        let large = json!({ "ok": true, "data": "x".repeat(300 * 1024) });
        assert_eq!(encode_response(Ok(large), 256 * 1024), Err(-4));
        let small = json!({ "ok": true, "data": "next" });
        let bytes = encode_response(Ok(small), 256 * 1024).expect("the next call is independent");
        assert!(!bytes.is_empty());
    }

    #[test]
    fn a_service_error_is_passed_through_without_serializing() {
        assert_eq!(encode_response(Err(-2), 1024), Err(-2));
    }

    #[test]
    fn a_module_view_hides_the_stream_and_local_artwork_urls() {
        let local = MediaTrack {
            id: "local".to_string(),
            source: LOCAL_SOURCE.to_string(),
            title: "local".to_string(),
            cover_url: Some("http://asset.localhost/C%3A%5Cmusic%5Ccover.jpg".to_string()),
            ..Default::default()
        };
        let yandex = MediaTrack {
            id: "yandex".to_string(),
            source: "yandex".to_string(),
            title: "yandex".to_string(),
            cover_url: Some("https://avatars.yandex.net/cover.jpg".to_string()),
            ..Default::default()
        };
        let state = MediaState {
            url: Some("http://asset.localhost/C%3A%5Cmusic%5Csong.mp3".to_string()),
            track: Some(local.clone()),
            queue: vec![local, yandex],
            ..Default::default()
        };

        let value = media_view(state).expect("the view serializes");
        assert!(value.get("url").is_none());
        assert!(value["track"].get("coverUrl").is_none());
        assert!(value["queue"][0].get("coverUrl").is_none());
        assert_eq!(
            value["queue"][1]["coverUrl"],
            "https://avatars.yandex.net/cover.jpg"
        );
    }

    #[test]
    fn request_envelopes_are_classified() {
        assert_eq!(parse_host_request("metrics"), HostRequest::Metrics);
        assert_eq!(
            parse_host_request(r#"{"service":"music","op":"likedPage","args":{"limit":50}}"#),
            HostRequest::Service {
                service: "music".to_string(),
                op: "likedPage".to_string(),
                args: json!({ "limit": 50 }),
            }
        );
        assert_eq!(
            parse_host_request(r#"{"service":"media","op":"historyPage"}"#),
            HostRequest::Service {
                service: "media".to_string(),
                op: "historyPage".to_string(),
                args: Value::Null,
            }
        );
        assert_eq!(parse_host_request("not json"), HostRequest::Invalid);
        assert_eq!(
            parse_host_request(r#"{"op":"liked"}"#),
            HostRequest::Invalid
        );
        assert_eq!(
            parse_host_request(r#"{"service":7,"op":"liked"}"#),
            HostRequest::Invalid
        );
        assert_eq!(parse_host_request("[]"), HostRequest::Invalid);
    }
}
