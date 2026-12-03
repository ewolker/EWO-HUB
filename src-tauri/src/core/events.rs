use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::broadcast;

/// Maximum number of events buffered for slow subscribers.
const CHANNEL_CAPACITY: usize = 256;

/// A single event travelling through the core event bus.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HubEvent {
    /// Event family: `log`, `module`, `permission`, `plugin`, `tick`.
    pub kind: String,
    /// Module the event originates from, if any.
    #[serde(default)]
    pub module_id: Option<String>,
    /// Concrete event name inside the family.
    #[serde(default)]
    pub name: String,
    /// Free-form payload.
    #[serde(default)]
    pub payload: Value,
    /// Unix epoch milliseconds.
    pub ts: u64,
}

impl HubEvent {
    pub fn new(kind: &str, name: &str, payload: Value) -> Self {
        Self {
            kind: kind.to_string(),
            module_id: None,
            name: name.to_string(),
            payload,
            ts: crate::core::logging::now_ms(),
        }
    }

    pub fn module(kind: &str, module_id: &str, name: &str, payload: Value) -> Self {
        Self {
            kind: kind.to_string(),
            module_id: Some(module_id.to_string()),
            name: name.to_string(),
            payload,
            ts: crate::core::logging::now_ms(),
        }
    }
}

/// In-process fan-out bus used by the core, the plugin host and the frontend.
#[derive(Clone)]
pub struct EventBus {
    tx: broadcast::Sender<HubEvent>,
}

impl EventBus {
    pub fn new() -> Self {
        let (tx, _rx) = broadcast::channel(CHANNEL_CAPACITY);
        Self { tx }
    }

    /// Broadcasts an event. Subscribers that lag behind simply miss events,
    /// the bus never blocks the producer.
    pub fn publish(&self, event: HubEvent) {
        let _ = self.tx.send(event);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<HubEvent> {
        self.tx.subscribe()
    }

    pub fn subscriber_count(&self) -> usize {
        self.tx.receiver_count()
    }
}

impl Default for EventBus {
    fn default() -> Self {
        Self::new()
    }
}
