use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// User configuration loaded from `config.toml`.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(default)]
pub struct Config {
    pub hotkey: String,
    pub ui_idle_timeout_secs: u64,
    pub extra_scan_dirs: Vec<PathBuf>,
    pub excluded_apps: Vec<String>,
    pub max_results: usize,
    pub autostart: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            hotkey: "Alt+Space".to_string(),
            ui_idle_timeout_secs: 300,
            extra_scan_dirs: Vec::new(),
            excluded_apps: Vec::new(),
            max_results: 10,
            autostart: false,
        }
    }
}

/// Returns the configuration directory (`<config_dir>/kasumi`).
pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("kasumi")
}

/// Returns the default configuration file path (`<config_dir>/kasumi/config.toml`).
pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

/// Returns the local data directory (`<data_local_dir>/kasumi`).
pub fn data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("kasumi")
}

/// Returns the SQLite database file path (`<data_local_dir>/kasumi/kasumi.db`).
pub fn db_path() -> PathBuf {
    data_dir().join("kasumi.db")
}

/// Returns the icon cache directory (`<data_local_dir>/kasumi/icons`).
pub fn icons_dir() -> PathBuf {
    data_dir().join("icons")
}

/// Loads `Config` from `path` (or the default `config_path()` if `None`).
///
/// If the file does not exist, returns `Config::default()`.
pub fn load_config(path: Option<&Path>) -> Result<Config, CoreError> {
    let resolved;
    let target = match path {
        Some(p) => p,
        None => {
            resolved = config_path();
            &resolved
        }
    };

    match fs::read_to_string(target) {
        Ok(content) => Ok(toml::from_str(&content)?),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(Config::default()),
        Err(err) => Err(CoreError::Io(err)),
    }
}

/// Writes a default `config.toml` to `path` if the file does not already exist.
pub fn save_default_config_if_missing(path: &Path) -> Result<(), CoreError> {
    if path.exists() {
        return Ok(());
    }

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let content = toml::to_string_pretty(&Config::default())?;
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => {
            use std::io::Write;
            file.write_all(content.as_bytes())?;
            Ok(())
        }
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(CoreError::Io(err)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_values_match_spec() {
        let cfg = Config::default();
        assert_eq!(cfg.hotkey, "Alt+Space");
        assert_eq!(cfg.ui_idle_timeout_secs, 300);
        assert!(cfg.extra_scan_dirs.is_empty());
        assert!(cfg.excluded_apps.is_empty());
        assert_eq!(cfg.max_results, 10);
        assert!(!cfg.autostart);
    }

    #[test]
    fn partial_toml_uses_defaults() {
        let cfg: Config = toml::from_str(r#"hotkey = "Ctrl+Space""#).unwrap();
        assert_eq!(cfg.hotkey, "Ctrl+Space");
        assert_eq!(cfg.ui_idle_timeout_secs, 300);
        assert_eq!(cfg.max_results, 10);
        assert!(!cfg.autostart);
    }

    #[test]
    fn save_and_load_roundtrip() {
        let dir = std::env::temp_dir().join(format!("kasumi-cfg-test-{}", std::process::id()));
        let path = dir.join("config.toml");
        let _ = fs::remove_dir_all(&dir);

        // Missing file returns defaults
        let loaded = load_config(Some(&path)).unwrap();
        assert_eq!(loaded, Config::default());

        // Save default if missing
        save_default_config_if_missing(&path).unwrap();
        assert!(path.exists());

        // Second call is a no-op
        save_default_config_if_missing(&path).unwrap();

        let reloaded = load_config(Some(&path)).unwrap();
        assert_eq!(reloaded, Config::default());

        let _ = fs::remove_dir_all(&dir);
    }
}
