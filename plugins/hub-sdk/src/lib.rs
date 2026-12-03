//! SDK for Project Hub modules.
//!
//! A module is a WebAssembly module that exports three functions and may
//! import a few host functions. The host calls the module with a JSON
//! request and expects a JSON response back.
//!
//! See docs/PLUGIN_API.md for the complete contract.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

// Host functions offered by the core. They live in the default "env"
// import namespace, which is what plain extern "C" declarations in Rust
// resolve to.
extern "C" {
    /// Writes a line into the shared application log.
    fn hub_log(ptr: *const u8, len: i32);
    /// Publishes an event onto the core event bus.
    fn hub_emit(ptr: *const u8, len: i32);
    /// Calls a privileged host service.
    ///
    /// Returns the number of bytes written into the output buffer, or a
    /// negative code: -1 unknown service, -2 permission denied, -3 no memory,
    /// -4 buffer too small.
    fn hub_host_call(kind_ptr: *const u8, kind_len: i32, out_ptr: *mut u8, out_cap: i32) -> i32;
}

/// Information about the core the module is running on.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CoreInfo {
    #[serde(default)]
    pub api_version: String,
}

/// A request delivered by the host.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Request {
    /// "describe" or "event".
    #[serde(default)]
    pub op: String,
    /// Unix epoch milliseconds.
    #[serde(default)]
    pub now: u64,
    /// Payload of an "event" request.
    #[serde(default)]
    pub event: Option<Value>,
    /// Extra arguments.
    #[serde(default)]
    pub args: Value,
    /// The module's own key/value state.
    #[serde(default)]
    pub state: Map<String, Value>,
    /// Permissions the user granted to this module.
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Interface language selected by the user ("en" or "ru").
    #[serde(default)]
    pub locale: String,
    #[serde(default)]
    pub core: CoreInfo,
}

impl Request {
    /// Interface language, defaulting to English when the host is older.
    pub fn locale(&self) -> &str {
        if self.locale.is_empty() {
            "en"
        } else {
            &self.locale
        }
    }
    /// Returns the event type, if this is an event request.
    pub fn event_type(&self) -> Option<&str> {
        self.event
            .as_ref()
            .and_then(|event| event.get("type"))
            .and_then(Value::as_str)
    }

    /// Returns the payload of the event.
    pub fn event_payload(&self) -> Value {
        self.event
            .as_ref()
            .and_then(|event| event.get("payload"))
            .cloned()
            .unwrap_or(Value::Null)
    }

    /// Returns the id of the node that produced the event.
    pub fn event_id(&self) -> Option<&str> {
        self.event
            .as_ref()
            .and_then(|event| event.get("id"))
            .and_then(Value::as_str)
    }

    /// Whether a permission was granted to this module.
    pub fn can(&self, permission: &str) -> bool {
        self.permissions.iter().any(|item| item == permission)
    }
}

/// Allocates a buffer inside the module's linear memory.
///
/// The host passes the returned pointer as "hub_call" argument and releases
/// it with "hub_free".
pub fn alloc(len: i32) -> i32 {
    if len <= 0 {
        return 0;
    }
    let mut buffer: Vec<u8> = Vec::with_capacity(len as usize);
    let ptr = buffer.as_mut_ptr();
    std::mem::forget(buffer);
    ptr as i32
}

/// Releases a buffer obtained from alloc.
pub fn free(ptr: i32, len: i32) {
    if ptr == 0 || len <= 0 {
        return;
    }
    unsafe {
        drop(Vec::from_raw_parts(ptr as *mut u8, 0, len as usize));
    }
}

/// Packs a pointer and a length into the single i64 the host expects.
pub fn pack(ptr: i32, len: i32) -> i64 {
    (((ptr as u32 as u64) << 32) | (len as u32 as u64)) as i64
}

/// Reads the request the host wrote into the module's memory.
pub fn read_request(ptr: i32, len: i32) -> Option<Request> {
    if ptr == 0 || len <= 0 {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u8, len as usize) };
    serde_json::from_slice(bytes).ok()
}

/// Writes a line into the shared application log.
pub fn log(message: impl AsRef<str>) {
    let bytes = message.as_ref().as_bytes();
    unsafe {
        hub_log(bytes.as_ptr(), bytes.len() as i32);
    }
}

/// Publishes an event onto the core event bus.
///
/// Requires the "events:emit" permission.
pub fn emit(value: &Value) {
    let bytes = match serde_json::to_vec(value) {
        Ok(bytes) => bytes,
        Err(_) => return,
    };
    unsafe {
        hub_emit(bytes.as_ptr(), bytes.len() as i32);
    }
}

/// Calls a privileged host service, currently "metrics".
pub fn host_call(kind: &str, out: &mut [u8]) -> Result<Value, HostError> {
    let kind_bytes = kind.as_bytes();
    let written = unsafe {
        hub_host_call(
            kind_bytes.as_ptr(),
            kind_bytes.len() as i32,
            out.as_mut_ptr(),
            out.len() as i32,
        )
    };

    match written {
        w if w > 0 => {
            let bytes = &out[..w as usize];
            serde_json::from_slice(bytes).map_err(|_| HostError::Malformed)
        }
        -1 => Err(HostError::UnknownService),
        -2 => Err(HostError::PermissionDenied),
        -3 => Err(HostError::NoMemory),
        -4 => Err(HostError::BufferTooSmall),
        _ => Err(HostError::UnknownService),
    }
}

/// Reasons a host call can fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostError {
    UnknownService,
    PermissionDenied,
    NoMemory,
    BufferTooSmall,
    Malformed,
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            HostError::UnknownService => "unknown host service",
            HostError::PermissionDenied => "permission denied",
            HostError::NoMemory => "module does not export a memory",
            HostError::BufferTooSmall => "buffer too small",
            HostError::Malformed => "malformed host response",
        };
        write!(f, "{text}")
    }
}

/// Formats a byte count with binary units.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    if bytes == 0 {
        return "0 B".to_string();
    }
    let index = ((bytes as f64).ln() / 1024f64.ln()).floor() as usize;
    let index = index.min(UNITS.len() - 1);
    let value = bytes as f64 / 1024f64.powi(index as i32);
    format!("{value:.1} {}", UNITS[index])
}

/// Formats a duration given in milliseconds.
pub fn format_duration(ms: u64) -> String {
    if ms < 1000 {
        return format!("{ms} ms");
    }
    let seconds = ms as f64 / 1000.0;
    if seconds < 60.0 {
        return format!("{seconds:.1} s");
    }
    let minutes = (seconds / 60.0).floor() as u64;
    format!("{minutes}m {}s", (seconds % 60.0).round() as u64)
}
