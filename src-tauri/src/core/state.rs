use serde::{Deserialize, Serialize};

/// Lifecycle phase of the application core.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AppPhase {
    Starting,
    Ready,
    Degraded,
    ShuttingDown,
}

impl AppPhase {
    pub fn as_str(self) -> &'static str {
        match self {
            AppPhase::Starting => "starting",
            AppPhase::Ready => "ready",
            AppPhase::Degraded => "degraded",
            AppPhase::ShuttingDown => "shutting-down",
        }
    }
}
