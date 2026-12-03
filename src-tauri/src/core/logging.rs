use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, RwLock};

use serde::{Deserialize, Serialize};

use crate::core::error::AppResult;
use crate::core::events::{EventBus, HubEvent};

/// Verbosity of the application log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

impl LogLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            LogLevel::Error => "ERROR",
            LogLevel::Warn => "WARN",
            LogLevel::Info => "INFO",
            LogLevel::Debug => "DEBUG",
            LogLevel::Trace => "TRACE",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.to_ascii_lowercase().as_str() {
            "error" => Some(LogLevel::Error),
            "warn" | "warning" => Some(LogLevel::Warn),
            "info" => Some(LogLevel::Info),
            "debug" => Some(LogLevel::Debug),
            "trace" => Some(LogLevel::Trace),
            _ => None,
        }
    }
}

/// One entry of the in-memory log ring buffer.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    pub ts: u64,
    pub level: String,
    pub target: String,
    pub message: String,
}

/// File backed logger with a bounded in-memory ring buffer.
///
/// The buffer keeps the Settings diagnostics page responsive without ever
/// reading the log file from disk.
pub struct Logger {
    level: RwLock<LogLevel>,
    file: Mutex<Option<File>>,
    #[allow(dead_code)]
    path: PathBuf,
    ring: Mutex<VecDeque<LogEntry>>,
    capacity: usize,
    bus: EventBus,
}

impl Logger {
    pub fn new(log_dir: &Path, level: LogLevel, capacity: usize, bus: EventBus) -> AppResult<Self> {
        std::fs::create_dir_all(log_dir)?;
        let path = log_dir.join("hub.log");
        let file = OpenOptions::new().create(true).append(true).open(&path)?;

        Ok(Self {
            level: RwLock::new(level),
            file: Mutex::new(Some(file)),
            path,
            ring: Mutex::new(VecDeque::with_capacity(capacity.min(1024))),
            capacity: capacity.clamp(16, 4096),
            bus,
        })
    }

    #[allow(dead_code)]
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn level(&self) -> LogLevel {
        *self.level.read().unwrap()
    }

    pub fn set_level(&self, level: LogLevel) {
        *self.level.write().unwrap() = level;
    }

    pub fn log(&self, level: LogLevel, target: &str, message: impl AsRef<str>) {
        if level > self.level() {
            return;
        }
        let message = message.as_ref();
        let entry = LogEntry {
            ts: now_ms(),
            level: level.as_str().to_string(),
            target: target.to_string(),
            message: message.to_string(),
        };

        let line = format!(
            "{} {:<5} [{}] {}\n",
            crate::core::logging::timestamp(entry.ts),
            entry.level,
            entry.target,
            entry.message
        );
        if let Some(file) = self.file.lock().unwrap().as_mut() {
            let _ = file.write_all(line.as_bytes());
            let _ = file.flush();
        }

        {
            let mut ring = self.ring.lock().unwrap();
            if ring.len() >= self.capacity {
                ring.pop_front();
            }
            ring.push_back(entry.clone());
        }

        self.bus.publish(HubEvent::new(
            "log",
            &level.as_str().to_ascii_lowercase(),
            serde_json::json!({
                "ts": entry.ts,
                "level": entry.level,
                "target": entry.target,
                "message": entry.message,
            }),
        ));
    }

    #[allow(dead_code)]
    pub fn error(&self, target: &str, message: impl AsRef<str>) {
        self.log(LogLevel::Error, target, message);
    }

    pub fn warn(&self, target: &str, message: impl AsRef<str>) {
        self.log(LogLevel::Warn, target, message);
    }

    pub fn info(&self, target: &str, message: impl AsRef<str>) {
        self.log(LogLevel::Info, target, message);
    }

    #[allow(dead_code)]
    pub fn debug(&self, target: &str, message: impl AsRef<str>) {
        self.log(LogLevel::Debug, target, message);
    }

    #[allow(dead_code)]
    pub fn trace(&self, target: &str, message: impl AsRef<str>) {
        self.log(LogLevel::Trace, target, message);
    }

    /// Returns the most recent entries, newest first.
    pub fn entries(&self, limit: usize) -> Vec<LogEntry> {
        let ring = self.ring.lock().unwrap();
        let take = if limit == 0 {
            ring.len()
        } else {
            limit.min(ring.len())
        };
        ring.iter().rev().take(take).cloned().collect()
    }
}

/// Unix epoch milliseconds.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or_default()
}

/// Formats epoch milliseconds as an ISO-8601 UTC timestamp.
pub fn timestamp(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let millis = ms % 1000;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{millis:03}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Howard Hinnant's days-from-civil inverse algorithm.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}
