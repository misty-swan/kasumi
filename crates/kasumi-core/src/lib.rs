pub mod config;
pub mod db;
pub mod error;
pub mod frecency;
pub mod ipc;
pub mod model;
pub mod search;

pub use config::{
    config_dir, config_path, data_dir, db_path, icons_dir, load_config,
    save_default_config_if_missing, Config,
};
pub use db::Database;
pub use error::CoreError;
pub use frecency::{decay_weight, frecency_bonus, frecency_score};
pub use ipc::{
    decode_frame, encode_frame, ipc_endpoint, read_frame, write_frame, DaemonToUi, UiToDaemon,
};
pub use model::{
    Action, AppEntry, AppSource, ExecuteOutcome, IconRef, Provider, SearchContext, SearchItem,
    UsageRecord, ACTION_LAUNCH, ACTION_LAUNCH_ELEVATED, ACTION_OPEN_DIR,
};
pub use search::SearchEngine;
