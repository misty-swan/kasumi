use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Default action ID for launching an application normally.
pub const ACTION_LAUNCH: &str = "launch";
/// Default action ID for launching an application with elevated privileges.
pub const ACTION_LAUNCH_ELEVATED: &str = "launch_elevated";
/// Default action ID for opening the application's containing directory.
pub const ACTION_OPEN_DIR: &str = "open_dir";
/// Default action ID for copying the application's executable path.
pub const ACTION_COPY_PATH: &str = "copy_path";

/// Policy for selecting which monitor displays the launcher window.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MonitorPolicy {
    #[default]
    Cursor,
    ActiveWindow,
    Primary,
}

/// Visual theme preference configured in `config.toml`.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    Dark,
    Light,
    System,
}

/// Origin from which an application entry was discovered.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum AppSource {
    StartMenu,
    StoreApp,
    CustomDir,
}

impl AppSource {
    /// Returns a stable string identifier suitable for persistence.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::StartMenu => "start_menu",
            Self::StoreApp => "store_app",
            Self::CustomDir => "custom_dir",
        }
    }

    /// Parses a persisted string identifier, falling back to `StartMenu` on unknown values.
    pub fn from_str_lossy(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "start_menu" | "startmenu" => Self::StartMenu,
            "store_app" | "storeapp" => Self::StoreApp,
            "custom_dir" | "customdir" => Self::CustomDir,
            _ => Self::StartMenu,
        }
    }
}

/// Indexed application metadata stored in SQLite and kept in memory by the daemon.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct AppEntry {
    pub id: String,
    pub name: String,
    pub alt_names: Vec<String>,
    pub exec_path: Option<PathBuf>,
    pub launch_args: Option<String>,
    pub working_dir: Option<PathBuf>,
    pub aumid: Option<String>,
    pub icon_hash: Option<String>,
    pub source: AppSource,
    pub updated_at: i64,
    #[serde(default)]
    pub shortcut_path: Option<PathBuf>,
}

/// Reference to a cached icon sent from the daemon to the UI.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum IconRef {
    CachePath(PathBuf),
    CacheKey(String),
}

/// Executable action associated with a `SearchItem`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub id: String,
    pub label: String,
}

/// Generic search result item rendered by the UI.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct SearchItem {
    pub id: String,
    pub provider_id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub icon: Option<IconRef>,
    pub score: u32,
    pub actions: Vec<Action>,
}

/// Context passed to providers when executing a search query.
#[derive(Clone, Debug)]
pub struct SearchContext {
    pub max_results: usize,
    pub now_unix: i64,
}

impl Default for SearchContext {
    fn default() -> Self {
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        Self {
            max_results: 10,
            now_unix,
        }
    }
}

/// Outcome returned after executing an action on a search item.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum ExecuteOutcome {
    CloseWindow,
    KeepOpen,
    UpdateQuery(String),
}

/// Abstraction for search and execution backends (apps, calculator, plugins, etc.).
pub trait Provider: Send + Sync {
    fn id(&self) -> &'static str;
    fn search(&self, query: &str, ctx: &SearchContext) -> Vec<SearchItem>;
    fn execute(&self, item_id: &str, action_id: &str) -> Result<ExecuteOutcome, CoreError>;

    fn execute_with_query(
        &self,
        item_id: &str,
        action_id: &str,
        _query: &str,
    ) -> Result<ExecuteOutcome, CoreError> {
        self.execute(item_id, action_id)
    }
}

/// Usage statistics for Frecency ranking.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageRecord {
    pub item_id: String,
    pub launch_count: u64,
    pub last_used_at: i64,
    /// Fixed-point EWMA score (`1000 == 1.0`). `0` falls back to `launch_count`.
    #[serde(default)]
    pub ewma_milli: u64,
}

/// Per-query selection history for Query-Item Affinity learning.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct QueryAffinityRecord {
    pub norm_query: String,
    pub item_id: String,
    pub select_count: u64,
    pub last_used_at: i64,
    /// Fixed-point EWMA score (`1000 == 1.0`). `0` falls back to `select_count`.
    #[serde(default)]
    pub ewma_milli: u64,
}
