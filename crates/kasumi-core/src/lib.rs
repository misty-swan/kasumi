pub mod calc;
pub mod config;
pub mod db;
pub mod error;
pub mod frecency;
pub mod ipc;
pub mod model;
pub mod romaji;
pub mod search;
pub mod updater;

pub use calc::{evaluate_expression, CalcResult};
pub use config::{
    config_dir, config_path, data_dir, db_path, icons_dir, load_config, load_config_lenient,
    matches_exclusion_rule, render_default_config_template, save_default_config_if_missing,
    save_default_config_if_missing_with_autostart, Config,
};
pub use db::Database;
pub use error::CoreError;
pub use frecency::{
    decay_weight, frecency_bonus, frecency_empty_score, frecency_score, query_affinity_bonus,
    MAX_FRECENCY_QUERY_BONUS,
};
pub use ipc::{
    decode_frame, encode_frame, ipc_endpoint, read_frame, write_frame, DaemonToUi, UiToDaemon,
};
pub use model::{
    Action, AppEntry, AppSource, ExecuteOutcome, IconRef, MonitorPolicy, Provider,
    QueryAffinityRecord, SearchContext, SearchItem, UsageRecord, ACTION_COPY_PATH,
    ACTION_LAUNCH, ACTION_LAUNCH_ELEVATED, ACTION_OPEN_DIR,
};
pub use romaji::{builtin_japanese_synonyms, romaji_to_hiragana};
pub use search::{
    compute_highlight_char_mask, normalize_query_key, SearchEngine, SearchOptions,
};
pub use updater::{
    is_newer_version, parse_github_latest_release_json, parse_semver, parse_sha256sums,
    verify_sha256, ReleaseInfo, ALLOWED_DOWNLOAD_URL_PREFIX, ALLOWED_HTML_URL_PREFIX,
    CHECKSUMS_ASSET_NAME, GITHUB_LATEST_RELEASE_API_URL, INSTALLER_ASSET_NAME,
    PORTABLE_ZIP_ASSET_NAME,
};
