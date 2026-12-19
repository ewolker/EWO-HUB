//! Integration test of the module sandbox.
//!
//! It loads the bundled demo module, calls it through the host and checks the
//! contract: a declarative view comes back, the state survives a call and a
//! permission that was not granted is refused.

use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use project_hub_lib::core::config::ConfigStore;
use project_hub_lib::core::events::EventBus;
use project_hub_lib::core::logging::{LogLevel, Logger};
use project_hub_lib::plugin::host::{CallRequest, MetricsSnapshot, ModuleHost};
use project_hub_lib::plugin::permissions::{self, PermissionSet};
use project_hub_lib::plugin::services::media::MediaService;
use project_hub_lib::plugin::services::music::MusicService;
use serde_json::Value;

fn demo_binary() -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("plugins")
        .join("demo")
        .join("bin")
        .join("demo.wasm");
    if path.exists() {
        Some(path)
    } else {
        None
    }
}

fn host(state_dir: PathBuf) -> ModuleHost {
    let bus = EventBus::new();
    let logger = Arc::new(
        Logger::new(&state_dir.join("logs"), LogLevel::Info, 64, bus.clone()).expect("logger"),
    );
    let music = Arc::new(
        MusicService::new(state_dir.join("secrets").join("yandex-music.bin")).expect("music"),
    );
    let media = Arc::new(MediaService::new(
        bus.clone(),
        music.clone(),
        state_dir.join("media-history.json"),
    ));
    let config = Arc::new(ConfigStore::load(&state_dir).expect("config"));
    ModuleHost::new(
        logger,
        bus,
        state_dir.join("state"),
        Arc::new(RwLock::new(MetricsSnapshot::default())),
        music,
        media,
        config,
    )
    .expect("host")
}

/// Returns a unique scratch directory, so a test never sees the state that a
/// previous run left behind.
fn scratch_dir(name: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    std::env::temp_dir().join(format!("project-hub-{name}-{stamp}"))
}

/// Finds the value of a metric node by its label.
fn metric_value(node: &Value, label: &str) -> Option<String> {
    if node.get("type").and_then(|t| t.as_str()) == Some("metric")
        && node.get("label").and_then(|l| l.as_str()) == Some(label)
    {
        return node
            .get("value")
            .and_then(|v| v.as_str())
            .map(|value| value.to_string());
    }
    node.get("children")
        .and_then(|children| children.as_array())
        .and_then(|children| children.iter().find_map(|child| metric_value(child, label)))
}

/// Finds a permission node by the permission it asks for.
fn asks_for(node: &Value, permission: &str) -> bool {
    if node.get("type").and_then(|t| t.as_str()) == Some("permission")
        && node.get("permission").and_then(|p| p.as_str()) == Some(permission)
    {
        return true;
    }
    node.get("children")
        .and_then(|children| children.as_array())
        .map(|children| children.iter().any(|child| asks_for(child, permission)))
        .unwrap_or(false)
}

/// Finds a button by the action it performs.
fn has_action(node: &Value, action: &str) -> bool {
    if node.get("type").and_then(|t| t.as_str()) == Some("button")
        && node.get("action").and_then(|value| value.as_str()) == Some(action)
    {
        return true;
    }
    node.get("children")
        .and_then(|children| children.as_array())
        .map(|children| children.iter().any(|child| has_action(child, action)))
        .unwrap_or(false)
}

/// Finds a host-rendered collection block with the requested section.
fn has_collection(node: &Value, section: &str) -> bool {
    if node.get("type").and_then(Value::as_str) == Some("collection")
        && node.get("section").and_then(Value::as_str) == Some(section)
    {
        return true;
    }
    node.get("children")
        .and_then(Value::as_array)
        .map(|children| children.iter().any(|child| has_collection(child, section)))
        .unwrap_or(false)
}

/// Finds a navigation entry by its container and dispatched action.
fn has_navigation_item(node: &Value, kind: &str, action: &str) -> bool {
    if node.get("type").and_then(Value::as_str) == Some(kind) {
        let found = node
            .get("items")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .any(|item| item.get("action").and_then(Value::as_str) == Some(action))
            })
            .unwrap_or(false);
        if found {
            return true;
        }
    }
    node.get("children")
        .and_then(Value::as_array)
        .map(|children| {
            children
                .iter()
                .any(|child| has_navigation_item(child, kind, action))
        })
        .unwrap_or(false)
}

fn music_binary() -> Option<PathBuf> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("plugins")
        .join("yandex-music")
        .join("bin")
        .join("yandex-music.wasm");
    if path.exists() {
        Some(path)
    } else {
        None
    }
}

#[test]
fn demo_module_answers_with_a_view() {
    let Some(binary) = demo_binary() else {
        eprintln!("demo module is not built, skipping the test");
        return;
    };

    let dir = scratch_dir("abi-test");
    let host = host(dir.clone());

    let mut grants = PermissionSet::new();
    grants.insert(permissions::LOG_WRITE);
    grants.insert(permissions::STATE_READ);
    grants.insert(permissions::STATE_WRITE);

    let response = host
        .call(
            "hub.demo.diagnostics",
            &binary,
            &grants,
            &CallRequest::new("describe"),
        )
        .expect("the module answers");

    let ui = response.get("ui").expect("the response carries a view");
    assert_eq!(ui.get("type").and_then(|t| t.as_str()), Some("stack"));
    assert!(
        ui.get("children").map(|c| c.is_array()).unwrap_or(false),
        "the view has children"
    );
}

#[test]
fn state_is_kept_between_calls() {
    let Some(binary) = demo_binary() else {
        eprintln!("demo module is not built, skipping the test");
        return;
    };

    let dir = scratch_dir("abi-state-test");
    let host = host(dir.clone());

    let mut grants = PermissionSet::new();
    grants.insert(permissions::LOG_WRITE);
    grants.insert(permissions::STATE_READ);
    grants.insert(permissions::STATE_WRITE);

    let tick = CallRequest::event("event", serde_json::json!({ "type": "tick" }));
    host.call("hub.demo.diagnostics", &binary, &grants, &tick)
        .expect("the module answers the tick");

    let response = host
        .call(
            "hub.demo.diagnostics",
            &binary,
            &grants,
            &CallRequest::new("describe"),
        )
        .expect("the module answers");

    let state = response
        .get("state")
        .expect("the response carries the state");
    assert_eq!(state.get("ticks").and_then(|t| t.as_u64()), Some(1));
}

#[test]
fn a_denied_permission_is_refused() {
    let Some(binary) = demo_binary() else {
        eprintln!("demo module is not built, skipping the test");
        return;
    };

    let dir = scratch_dir("abi-permission-test");
    let host = host(dir.clone());

    // Only the log permission is granted: the metrics call must be refused.
    let mut grants = PermissionSet::new();
    grants.insert(permissions::LOG_WRITE);

    let response = host
        .call(
            "hub.demo.diagnostics",
            &binary,
            &grants,
            &CallRequest::new("describe"),
        )
        .expect("the module answers");

    let ui = response.get("ui").expect("the response carries a view");
    assert!(
        asks_for(ui, "host:metrics"),
        "the module asks the user for the missing permission"
    );
    assert_eq!(
        metric_value(ui, "working set").as_deref(),
        Some("n/a"),
        "no host metrics are exposed without the permission"
    );
}

#[test]
fn music_module_asks_for_its_permissions() {
    let Some(binary) = music_binary() else {
        eprintln!("music module is not built, skipping the test");
        return;
    };

    let host = host(scratch_dir("music-permission-test"));
    let mut grants = PermissionSet::new();
    grants.insert(permissions::STATE_READ);
    grants.insert(permissions::STATE_WRITE);

    let response = host
        .call(
            "yandex.music",
            &binary,
            &grants,
            &CallRequest::new("describe"),
        )
        .expect("the module answers");

    let ui = response.get("ui").expect("the response carries a view");
    assert!(asks_for(ui, permissions::MUSIC_YANDEX));
    assert!(asks_for(ui, permissions::AUDIO_PLAY));
}

#[test]
fn music_module_offers_the_account_flow() {
    let Some(binary) = music_binary() else {
        eprintln!("music module is not built, skipping the test");
        return;
    };

    let host = host(scratch_dir("music-auth-test"));
    let mut grants = PermissionSet::new();
    grants.insert(permissions::STATE_READ);
    grants.insert(permissions::STATE_WRITE);
    grants.insert(permissions::MUSIC_YANDEX);
    grants.insert(permissions::AUDIO_PLAY);

    let response = host
        .call(
            "yandex.music",
            &binary,
            &grants,
            &CallRequest::new("describe"),
        )
        .expect("the module answers");

    let ui = response.get("ui").expect("the response carries a view");
    assert!(
        has_action(ui, "auth:start"),
        "without a stored token the module offers to connect an account"
    );
}

#[test]
fn music_liked_view_opens_the_host_collection() {
    let Some(binary) = music_binary() else {
        eprintln!("music module is not built, skipping the test");
        return;
    };

    let dir = scratch_dir("music-liked-test");
    std::fs::create_dir_all(dir.join("state")).expect("state dir");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default();
    let ids: Vec<String> = (0..300).map(|index| format!("{index}")).collect();
    let tracks: Vec<Value> = (0..200)
        .map(|index| {
            serde_json::json!({
                "id": format!("{index}"),
                "title": format!("Track {index}"),
                "artists": ["Artist"],
                "artistIds": ["1"],
                "albumTitle": "Album",
                "albumId": "2",
                "coverUrl": null,
                "durationMs": 180000,
                "available": true,
                "preview": false,
            })
        })
        .collect();
    let state = serde_json::json!({
        "connected": true,
        "login": "tester",
        "status_checked_at": now,
        "view": "liked",
        "liked_total": 300,
        "liked_cursor": "v1.0000000000000000.100.00000000000000000000000000000000",
        "cache": {
            "likedIds": ids,
            "likedTracks": tracks,
        },
    });
    std::fs::write(
        dir.join("state").join("yandex.music.json"),
        state.to_string(),
    )
    .expect("seed state");

    let host = host(dir);
    let mut grants = PermissionSet::new();
    grants.insert(permissions::STATE_READ);
    grants.insert(permissions::STATE_WRITE);
    grants.insert(permissions::MUSIC_YANDEX);
    grants.insert(permissions::AUDIO_PLAY);

    let response = host
        .call(
            "yandex.music",
            &binary,
            &grants,
            &CallRequest::new("describe"),
        )
        .expect("the module answers");
    let ui = response.get("ui").expect("the response carries a view");
    assert!(
        has_navigation_item(ui, "actions", "tab:history")
            && !has_navigation_item(ui, "tabs", "tab:history"),
        "history lives in the header menu rather than the primary tabs"
    );
    assert!(
        has_collection(ui, "liked"),
        "the liked tab asks the host collection for its liked section"
    );
    assert!(
        !has_action(ui, "liked:more"),
        "paging belongs to the host collection, not to the module"
    );
}

#[test]
fn music_collection_opens_without_an_account() {
    let Some(binary) = music_binary() else {
        eprintln!("music module is not built, skipping the test");
        return;
    };

    let dir = scratch_dir("music-offline-collection-test");
    std::fs::create_dir_all(dir.join("state")).expect("state dir");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default();
    let state = serde_json::json!({
        "connected": false,
        "status_checked_at": now,
        "view": "library",
    });
    std::fs::write(
        dir.join("state").join("yandex.music.json"),
        state.to_string(),
    )
    .expect("seed state");

    let host = host(dir);
    let mut grants = PermissionSet::new();
    grants.insert(permissions::STATE_READ);
    grants.insert(permissions::STATE_WRITE);
    grants.insert(permissions::MUSIC_YANDEX);
    grants.insert(permissions::AUDIO_PLAY);

    let response = host
        .call(
            "yandex.music",
            &binary,
            &grants,
            &CallRequest::new("describe"),
        )
        .expect("the module answers");
    let ui = response.get("ui").expect("the response carries a view");
    assert!(
        has_collection(ui, "all"),
        "downloads stay reachable without a Yandex account"
    );
    assert!(
        has_action(ui, "auth:start"),
        "the offline collection header still offers to connect an account"
    );
}

#[test]
fn music_external_version_search_is_available_without_a_yandex_grant() {
    let Some(binary) = music_binary() else { return };
    let host = host(scratch_dir("music-guest-edition"));
    let mut grants = PermissionSet::new();
    grants.insert(permissions::STATE_READ);
    grants.insert(permissions::STATE_WRITE);
    for event in [
        serde_json::json!({"type": "action", "action": "tab:search"}),
        serde_json::json!({"type": "action", "action": "type:uncensored"}),
        serde_json::json!({"type": "input", "id": "query", "value": "Track"}),
    ] {
        host.call(
            "yandex.music",
            &binary,
            &grants,
            &CallRequest::event("event", event),
        )
        .expect("guest search action");
    }
    let response = host
        .call(
            "yandex.music",
            &binary,
            &grants,
            &CallRequest::event(
                "event",
                serde_json::json!({"type": "action", "action": "search"}),
            ),
        )
        .expect("guest submits query");
    let ui = response["ui"].to_string();
    assert!(ui.contains("\"type\":\"catalogSearch\""));
    assert!(ui.contains("\"uncensored\":true"));
    assert!(ui.contains("\"query\":\"Track\""));
    assert!(ui.contains("\"allowAudio\":false"));
}
