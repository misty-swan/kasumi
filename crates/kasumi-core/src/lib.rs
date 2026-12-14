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
    config_dir, config_path, data_dir, db_path, expand_env_vars, icons_dir, load_config,
    load_config_lenient, matches_exclusion_rule, render_default_config_template,
    render_updated_config_toml, save_config_preserving_comments, save_default_config_if_missing,
    save_default_config_if_missing_with_autostart, updates_dir, wildcard_match, Config,
    DEFAULT_WEB_SEARCH_URL,
};
pub use db::Database;
pub use error::CoreError;
pub use frecency::{
    base_exponential_decay, decay_weight, frecency_bonus, frecency_bonus_record,
    frecency_empty_score, frecency_empty_score_record, frecency_score, frecency_score_record,
    next_ewma_milli, query_affinity_bonus, query_affinity_bonus_record, EWMA_SCALE,
    MAX_FRECENCY_QUERY_BONUS,
};
pub use ipc::{
    daemon_mutex_name, decode_frame, encode_frame, ipc_endpoint, read_frame, settings_mutex_name,
    user_instance_token, user_instance_token_from, write_frame, DaemonToUi, UiToDaemon,
    MAX_FRAME_SIZE,
};
pub use model::{
    Action, AppEntry, AppSource, ExecuteOutcome, IconRef, MonitorPolicy, Provider,
    QueryAffinityRecord, SearchContext, SearchItem, ThemePreference, UsageRecord, ACTION_COPY_PATH,
    ACTION_LAUNCH, ACTION_LAUNCH_ELEVATED, ACTION_OPEN_DIR,
};
pub use romaji::{builtin_japanese_synonyms, romaji_to_hiragana, romaji_to_hiragana_exact_n};
pub use search::{
    compute_highlight_char_mask, normalize_prolonged_vowels, normalize_query_key, SearchEngine,
    SearchOptions,
};
pub use updater::{
    is_newer_version, parse_github_latest_release_json, parse_semver, parse_sha256sums,
    verify_sha256, ReleaseInfo, ALLOWED_DOWNLOAD_URL_PREFIX, ALLOWED_HTML_URL_PREFIX,
    CHECKSUMS_ASSET_NAME, GITHUB_LATEST_RELEASE_API_URL, INSTALLER_ASSET_NAME,
    PORTABLE_ZIP_ASSET_NAME,
};
