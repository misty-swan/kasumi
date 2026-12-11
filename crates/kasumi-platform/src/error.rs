use thiserror::Error;

/// Errors returned by OS-specific platform integrations.
#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("OS API error: {0}")]
    Os(String),

    #[error("Unsupported platform operation: {0}")]
    Unsupported(String),

    #[error("Invalid hotkey specification: {0}")]
    InvalidHotkey(String),

    #[error("Hotkey already registered by another application: {0}")]
    HotkeyConflict(String),

    #[error("File watcher error: {0}")]
    Notify(String),
}

impl From<notify::Error> for PlatformError {
    fn from(err: notify::Error) -> Self {
        Self::Notify(err.to_string())
    }
}
