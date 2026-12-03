use std::fmt;

use serde::{ser::SerializeStruct, Serialize, Serializer};

/// Error type shared by the core, the plugin manager and the IPC layer.
#[derive(Debug)]
#[allow(dead_code)]
pub enum AppError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Config(String),
    Plugin(String),
    Wasm(String),
    NotFound(String),
    PermissionDenied(String),
}

impl AppError {
    pub fn code(&self) -> &'static str {
        match self {
            AppError::Io(_) => "io",
            AppError::Json(_) => "json",
            AppError::Config(_) => "config",
            AppError::Plugin(_) => "plugin",
            AppError::Wasm(_) => "wasm",
            AppError::NotFound(_) => "not_found",
            AppError::PermissionDenied(_) => "permission_denied",
        }
    }

    pub fn plugin(message: impl Into<String>) -> Self {
        AppError::Plugin(message.into())
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        AppError::NotFound(message.into())
    }

    pub fn wasm(message: impl Into<String>) -> Self {
        AppError::Wasm(message.into())
    }

    pub fn permission_denied(message: impl Into<String>) -> Self {
        AppError::PermissionDenied(message.into())
    }
}

impl fmt::Display for AppError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AppError::Io(err) => write!(f, "io error: {err}"),
            AppError::Json(err) => write!(f, "json error: {err}"),
            AppError::Config(msg) => write!(f, "configuration error: {msg}"),
            AppError::Plugin(msg) => write!(f, "plugin error: {msg}"),
            AppError::Wasm(msg) => write!(f, "wasm error: {msg}"),
            AppError::NotFound(msg) => write!(f, "not found: {msg}"),
            AppError::PermissionDenied(msg) => write!(f, "permission denied: {msg}"),
        }
    }
}

impl std::error::Error for AppError {}

impl From<std::io::Error> for AppError {
    fn from(value: std::io::Error) -> Self {
        AppError::Io(value)
    }
}

impl From<serde_json::Error> for AppError {
    fn from(value: serde_json::Error) -> Self {
        AppError::Json(value)
    }
}

impl Serialize for AppError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("AppError", 2)?;
        state.serialize_field("code", self.code())?;
        state.serialize_field("message", &self.to_string())?;
        state.end()
    }
}

pub type AppResult<T> = Result<T, AppError>;
