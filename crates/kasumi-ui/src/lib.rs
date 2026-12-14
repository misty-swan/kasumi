//! Kasumi launcher UI built with Iced 0.13 (`tiny-skia` software renderer).

pub mod app;
pub mod icon_lru;
pub mod ipc_client;
pub mod settings;
pub mod theme;

use std::path::PathBuf;

use crate::app::AppConfig;

/// Entry point for the Kasumi UI process (starts visible).
pub fn run_ui(
    config_path: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    run_ui_with_options(config_path, false)
}

/// Entry point for the Kasumi UI process with optional `--hidden` prewarm mode.
///
/// Uses [`kasumi_core::load_config_lenient`] so syntax errors in `config.toml`
/// fall back safely to defaults instead of crashing the UI process.
pub fn run_ui_with_options(
    config_path: Option<PathBuf>,
    start_hidden: bool,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let (config, warning) = kasumi_core::load_config_lenient(config_path.as_deref());
    if let Some(warn_msg) = warning {
        tracing::warn!("{warn_msg}");
    }

    let endpoint = kasumi_core::ipc_endpoint();
    let icons_dir = kasumi_core::icons_dir();

    tracing::info!(
        "starting kasumi-ui (endpoint={}, trim_after={}s, idle_timeout={}s, start_hidden={})",
        endpoint,
        config.ui_trim_after_secs,
        config.ui_idle_timeout_secs,
        start_hidden
    );

    app::run(AppConfig {
        endpoint,
        ui_trim_after_secs: config.ui_trim_after_secs,
        ui_idle_timeout_secs: config.ui_idle_timeout_secs,
        icons_dir,
        reset_ime_on_show: config.reset_ime_on_show,
        monitor_policy: config.monitor_policy,
        start_hidden,
    })?;

    Ok(())
}

/// Entry point for the standalone Kasumi settings GUI (`kasumi --settings`).
pub fn run_settings(config_path: Option<PathBuf>) -> Result<(), String> {
    settings::run(config_path)
}
