//! Diagnostics - the reference module of Project Hub.
//!
//! It demonstrates the whole module contract: a declarative interface, a
//! privileged host call that requires a permission, persisted state and the
//! core driven tick loop.

use hub_sdk::{
    alloc, format_bytes, format_duration, free, host_call, log, pack, read_request, HostError,
    Request,
};
use serde_json::{json, Map, Value};

/// Entry point required by the host: hands the request to the module logic.
#[no_mangle]
pub extern "C" fn hub_call(req_ptr: i32, req_len: i32) -> i64 {
    let Some(request) = read_request(req_ptr, req_len) else {
        return 0;
    };

    let response = handle(&request);
    let data = serde_json::to_vec(&response).unwrap_or_default();
    if data.is_empty() {
        return 0;
    }

    let ptr = alloc(data.len() as i32);
    unsafe {
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, data.len());
    }
    pack(ptr, data.len() as i32)
}

/// Allocates a buffer inside the module's linear memory.
#[no_mangle]
pub extern "C" fn hub_alloc(len: i32) -> i32 {
    alloc(len)
}

/// Releases a buffer previously allocated by the module.
#[no_mangle]
pub extern "C" fn hub_free(ptr: i32, len: i32) {
    free(ptr, len);
}

/// The module logic: every request produces a new view and the new state.
fn handle(request: &Request) -> Value {
    let mut state = request.state.clone();

    match request.op.as_str() {
        "describe" => build_view(request, &mut state, false),
        "event" => match request.event_type() {
            Some("tick") => build_view(request, &mut state, true),
            Some("action") => {
                let action = request
                    .event
                    .as_ref()
                    .and_then(|event| event.get("action"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                match action {
                    "reset" => {
                        state.insert("counter".to_string(), json!(0));
                        log("counter reset by the user");
                    }
                    "ping" => {
                        if request.can("events:emit") {
                            hub_sdk::emit(&json!({
                                "kind": "demo",
                                "message": "ping from the diagnostics module",
                                "at": request.now,
                            }));
                        } else {
                            log("ping skipped: permission 'events:emit' is not granted");
                        }
                    }
                    other => log(format!("unknown action '{other}'")),
                }
                build_view(request, &mut state, false)
            }
            _ => build_view(request, &mut state, false),
        },
        _ => build_view(request, &mut state, false),
    }
}

/// Builds the declarative interface of the module.
fn build_view(request: &Request, state: &mut Map<String, Value>, bump: bool) -> Value {
    let counter = state
        .get("counter")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    let ticks = state.get("ticks").and_then(Value::as_u64).unwrap_or_default();
    let (counter, ticks) = if bump {
        (counter + 1, ticks + 1)
    } else {
        (counter, ticks)
    };

    state.insert("counter".to_string(), json!(counter));
    state.insert("ticks".to_string(), json!(ticks));
    state
        .entry("first_seen".to_string())
        .or_insert_with(|| json!(request.now));

    let metrics = read_metrics();
    let has_metrics = request.can("host:metrics");

    let mut children: Vec<Value> = Vec::new();

    if !has_metrics {
        children.push(json!({
            "type": "permission",
            "permission": "host:metrics",
            "title": "host:metrics is not granted",
            "description": "The module reads the memory and uptime counters of the host process. Grant the permission to see live values.",
        }));
    }

    children.push(json!({
        "type": "grid",
        "columns": 3,
        "children": [
            metric("working set", metrics.as_ref().and_then(|m| m.get("rssBytes")).and_then(Value::as_u64).map(format_bytes).unwrap_or_else(|| "n/a".to_string())),
            metric("uptime", metrics.as_ref().and_then(|m| m.get("uptimeMs")).and_then(Value::as_u64).map(format_duration).unwrap_or_else(|| "n/a".to_string())),
            metric("sandboxes", metrics.as_ref().and_then(|m| m.get("wasmInstances")).and_then(Value::as_u64).map(|value| value.to_string()).unwrap_or_else(|| "n/a".to_string())),
        ],
    }));

    children.push(json!({
        "type": "panel",
        "title": "session",
        "children": [
            {
                "type": "kv",
                "items": [
                    { "key": "counter", "value": counter.to_string() },
                    { "key": "ticks", "value": ticks.to_string() },
                    { "key": "first seen", "value": format_clock(state.get("first_seen").and_then(Value::as_u64).unwrap_or_default()) },
                    { "key": "permissions", "value": request.permissions.join(", ") },
                    { "key": "core api", "value": request.core.api_version.clone() },
                ],
            },
        ],
    }));

    children.push(json!({
        "type": "panel",
        "title": "actions",
        "children": [
            {
                "type": "stack",
                "dir": "horizontal",
                "children": [
                    { "type": "button", "id": "reset", "action": "reset", "label": "reset counter", "variant": "default" },
                    { "type": "button", "id": "ping", "action": "ping", "label": "ping host", "variant": "accent" },
                ],
            },
        ],
    }));

    children.push(json!({
        "type": "panel",
        "title": "event log",
        "subtitle": "last events of this module",
        "children": [
            {
                "type": "log",
                "items": [
                    { "ts": format_clock(request.now), "level": "info", "message": format!("module active, {ticks} ticks processed") },
                    { "ts": format_clock(request.now), "level": "info", "message": format!("counter persisted at {counter}") },
                ],
            },
        ],
    }));

    json!({
        "ui": { "type": "stack", "children": children },
        "state": state,
    })
}

/// Helper for building a metric node.
fn metric(label: &str, value: String) -> Value {
    json!({ "type": "metric", "label": label, "value": value })
}

/// Reads the host metrics, if the permission was granted.
fn read_metrics() -> Option<Value> {
    let mut buffer = vec![0u8; 2048];
    match host_call("metrics", &mut buffer) {
        Ok(value) => Some(value),
        Err(HostError::PermissionDenied) => None,
        Err(err) => {
            log(format!("host call failed: {err}"));
            None
        }
    }
}

/// Formats epoch milliseconds as HH:MM:SS.
fn format_clock(ms: u64) -> String {
    if ms == 0 {
        return "--:--:--".to_string();
    }
    let seconds = ms / 1000;
    format!(
        "{:02}:{:02}:{:02}",
        (seconds / 3600) % 24,
        (seconds / 60) % 60,
        seconds % 60
    )
}
