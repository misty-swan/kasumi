//! Kasumi launcher UI built with Iced 0.13 (`tiny-skia` software renderer).

pub mod app;
pub mod icon_lru;
pub mod ipc_client;
pub mod theme;

use std::path::PathBuf;

use crate::app::AppConfig;

/// Entry point for the Kasumi UI process.
///
/// Loads configuration from `config_path` (or the default config location when `None`),
/// connects to the daemon IPC endpoint, and starts the Iced event loop.
pub fn run_ui(
    config_path: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let config = kasumi_core::load_config(config_path.as_deref())?;
    let endpoint = kasumi_core::ipc_endpoint();
    let icons_dir = kasumi_core::icons_dir();

    tracing::info!(
        "starting kasumi-ui (endpoint={}, idle_timeout={}s)",
        endpoint,
        config.ui_idle_timeout_secs
    );

    app::run(AppConfig {
        endpoint,
        ui_idle_timeout_secs: config.ui_idle_timeout_secs,
        icons_dir,
    })?;

    Ok(())
}
