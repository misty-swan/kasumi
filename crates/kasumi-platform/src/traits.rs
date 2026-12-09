use std::path::{Path, PathBuf};

use kasumi_core::AppEntry;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use raw_window_handle::RawWindowHandle;

use crate::error::PlatformError;

/// Parsed global hotkey specification (e.g., `"Alt+Space"`, `"Ctrl+Shift+K"`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotkeySpec {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub key: String,
}

impl HotkeySpec {
    /// Parses a human-readable hotkey string such as `"Alt+Space"`, `"Ctrl+Shift+K"`,
    /// or `"Super+Space"`. Matching is case-insensitive.
    pub fn parse(spec: &str) -> Result<Self, PlatformError> {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return Err(PlatformError::InvalidHotkey(
                "hotkey specification cannot be empty".to_string(),
            ));
        }

        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut win = false;
        let mut key: Option<String> = None;

        for raw_part in trimmed.split('+') {
            let part = raw_part.trim();
            if part.is_empty() {
                return Err(PlatformError::InvalidHotkey(format!(
                    "empty token in hotkey specification: '{spec}'"
                )));
            }

            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "alt" | "option" | "opt" => alt = true,
                "shift" => shift = true,
                "win" | "super" | "meta" | "cmd" | "command" => win = true,
                _ => {
                    if key.is_some() {
                        return Err(PlatformError::InvalidHotkey(format!(
                            "multiple primary keys in hotkey specification: '{spec}'"
                        )));
                    }
                    key = Some(normalize_key_name(part));
                }
            }
        }

        let key = key.ok_or_else(|| {
            PlatformError::InvalidHotkey(format!(
                "missing primary key in hotkey specification: '{spec}'"
            ))
        })?;

        Ok(Self {
            ctrl,
            alt,
            shift,
            win,
            key,
        })
    }
}

fn normalize_key_name(raw: &str) -> String {
    let lower = raw.to_ascii_lowercase();
    match lower.as_str() {
        "space" => "Space".to_string(),
        "enter" | "return" => "Enter".to_string(),
        "esc" | "escape" => "Escape".to_string(),
        "tab" => "Tab".to_string(),
        "backspace" => "Backspace".to_string(),
        "delete" | "del" => "Delete".to_string(),
        "insert" | "ins" => "Insert".to_string(),
        "home" => "Home".to_string(),
        "end" => "End".to_string(),
        "pageup" | "pgup" => "PageUp".to_string(),
        "pagedown" | "pgdn" => "PageDown".to_string(),
        "up" => "Up".to_string(),
        "down" => "Down".to_string(),
        "left" => "Left".to_string(),
        "right" => "Right".to_string(),
        _ if lower.len() == 1 => lower.to_ascii_uppercase(),
        _ if lower.starts_with('f')
            && lower.len() >= 2
            && lower[1..].chars().all(|c| c.is_ascii_digit()) =>
        {
            lower.to_ascii_uppercase()
        }
        _ => raw.to_string(),
    }
}

/// Discovers installed applications and reports directories to watch for changes.
pub trait AppScanner: Send + Sync {
    fn scan_apps(&self, extra_dirs: &[PathBuf]) -> Result<Vec<AppEntry>, PlatformError>;
    fn watch_dirs(&self, extra_dirs: &[PathBuf]) -> Vec<PathBuf>;
}

/// Extracts application icons as PNG-encoded bytes.
pub trait IconExtractor: Send + Sync {
    fn extract_png(&self, entry: &AppEntry, size: u32) -> Result<Option<Vec<u8>>, PlatformError>;
}

/// Launches applications or reveals their installation directory.
pub trait AppLauncher: Send + Sync {
    fn launch(&self, entry: &AppEntry, elevated: bool) -> Result<(), PlatformError>;
    fn open_install_dir(&self, entry: &AppEntry) -> Result<(), PlatformError>;
}

/// Performs OS-specific window and IME control.
pub trait WindowHelper: Send + Sync {
    fn turn_off_ime(&self, window_handle: RawWindowHandle);
    fn force_foreground(&self, window_handle: RawWindowHandle);
    fn allow_set_foreground(&self, pid: u32);
    fn configure_tool_window(&self, window_handle: RawWindowHandle);
}

/// Handle returned by [`HotkeyListener::listen`] to stop listening and unregister the hotkey.
pub trait HotkeyHandle: Send {
    fn stop(&self);
}

/// Registers a global hotkey and invokes a callback whenever it is triggered.
pub trait HotkeyListener: Send + Sync {
    fn listen(
        &self,
        hotkey: HotkeySpec,
        on_trigger: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn HotkeyHandle>, PlatformError>;
}

/// Manages OS login autostart registration for the daemon.
pub trait AutostartManager: Send + Sync {
    fn enable(&self, exe_path: &Path) -> Result<(), PlatformError>;
    fn disable(&self) -> Result<(), PlatformError>;
    fn is_enabled(&self) -> Result<bool, PlatformError>;
}

/// Actions triggered by user interaction with the system tray icon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    /// Open or toggle the launcher window.
    OpenLauncher,
    /// Open the configuration file (`config.toml`) in the default editor.
    OpenConfig,
    /// Exit the Kasumi daemon cleanly.
    Exit,
}

/// Handle returned by [`TrayIcon::start`] to remove the tray icon and stop its event loop.
pub trait TrayHandle: Send {
    fn stop(&self);
}

/// Manages a persistent system tray (notification area) icon and context menu.
pub trait TrayIcon: Send + Sync {
    fn start(
        &self,
        tooltip: &str,
        on_action: Box<dyn Fn(TrayAction) + Send + Sync>,
    ) -> Result<Box<dyn TrayHandle>, PlatformError>;
}

/// Watches application directories for filesystem changes using `notify`.
pub struct FileWatcher {
    _watcher: RecommendedWatcher,
}

impl FileWatcher {
    /// Starts watching all existing directories in `dirs` recursively.
    /// Non-existent paths are skipped silently.
    pub fn start_watching(
        dirs: &[PathBuf],
        on_change: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Self, PlatformError> {
        let mut watcher = notify::recommended_watcher(move |res: Result<Event, notify::Error>| {
            match res {
                Ok(event) => {
                    if matches!(
                        event.kind,
                        EventKind::Create(_)
                            | EventKind::Modify(_)
                            | EventKind::Remove(_)
                            | EventKind::Any
                    ) {
                        on_change();
                    }
                }
                Err(err) => {
                    tracing::warn!("file watcher event error: {err}");
                }
            }
        })
        .map_err(|e| PlatformError::Notify(e.to_string()))?;

        for dir in dirs {
            if dir.exists() && dir.is_dir() {
                watcher
                    .watch(dir, RecursiveMode::Recursive)
                    .map_err(|e| PlatformError::Notify(e.to_string()))?;
            } else {
                tracing::debug!("skipping non-existent watch directory: {}", dir.display());
            }
        }

        Ok(Self { _watcher: watcher })
    }
}

const DEFAULT_EXCLUDED_EXTENSIONS: &[&str] = &["url", "chm"];
const DEFAULT_EXCLUDED_KEYWORDS: &[&str] = &["uninstall", "アンインストール", "help", "readme"];

/// Returns `true` if a discovered shortcut or application entry should be excluded
/// based on default filtering rules and user-configured exclusions.
pub fn should_exclude_entry(name: &str, path: Option<&Path>, user_excluded: &[String]) -> bool {
    if let Some(ext) = path
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
    {
        let ext_lower = ext.to_ascii_lowercase();
        if DEFAULT_EXCLUDED_EXTENSIONS.contains(&ext_lower.as_str()) {
            return true;
        }
    }

    let name_lower = name.trim().to_lowercase();
    for keyword in DEFAULT_EXCLUDED_KEYWORDS {
        if name_lower.contains(keyword) {
            return true;
        }
    }

    for excluded in user_excluded {
        let excluded_trimmed = excluded.trim();
        if !excluded_trimmed.is_empty() && name_lower == excluded_trimmed.to_lowercase() {
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_alt_space() {
        let spec = HotkeySpec::parse("Alt+Space").expect("should parse Alt+Space");
        assert!(!spec.ctrl);
        assert!(spec.alt);
        assert!(!spec.shift);
        assert!(!spec.win);
        assert_eq!(spec.key, "Space");
    }

    #[test]
    fn parse_ctrl_shift_k_case_insensitive() {
        let spec = HotkeySpec::parse("ctrl + SHIFT + k").expect("should parse Ctrl+Shift+K");
        assert!(spec.ctrl);
        assert!(!spec.alt);
        assert!(spec.shift);
        assert!(!spec.win);
        assert_eq!(spec.key, "K");
        assert_eq!(spec, HotkeySpec::parse("Ctrl+Shift+K").unwrap());
    }

    #[test]
    fn parse_super_space() {
        let spec = HotkeySpec::parse("Super+Space").expect("should parse Super+Space");
        assert!(!spec.ctrl);
        assert!(!spec.alt);
        assert!(!spec.shift);
        assert!(spec.win);
        assert_eq!(spec.key, "Space");
    }

    #[test]
    fn parse_win_and_function_key() {
        let spec = HotkeySpec::parse("Win+f12").expect("should parse Win+f12");
        assert!(spec.win);
        assert_eq!(spec.key, "F12");
    }

    #[test]
    fn parse_invalid_hotkeys() {
        assert!(HotkeySpec::parse("").is_err());
        assert!(HotkeySpec::parse("   ").is_err());
        assert!(HotkeySpec::parse("Alt+").is_err());
        assert!(HotkeySpec::parse("+Space").is_err());
        assert!(HotkeySpec::parse("Ctrl+Alt").is_err());
        assert!(HotkeySpec::parse("Ctrl+A+B").is_err());
    }

    #[test]
    fn exclude_by_extension() {
        assert!(should_exclude_entry(
            "Website",
            Some(Path::new("/apps/docs.url")),
            &[]
        ));
        assert!(should_exclude_entry(
            "Manual",
            Some(Path::new("/apps/manual.CHM")),
            &[]
        ));
        assert!(!should_exclude_entry(
            "Visual Studio Code",
            Some(Path::new("/apps/code.lnk")),
            &[]
        ));
    }

    #[test]
    fn exclude_by_default_keywords() {
        assert!(should_exclude_entry("Uninstall Firefox", None, &[]));
        assert!(should_exclude_entry("アプリのアンインストール", None, &[]));
        assert!(should_exclude_entry("Git Help", None, &[]));
        assert!(should_exclude_entry("README", None, &[]));
        assert!(!should_exclude_entry("Firefox", None, &[]));
    }

    #[test]
    fn exclude_by_user_list() {
        let excluded = vec!["OneDrive".to_string(), "Edge".to_string()];
        assert!(should_exclude_entry("onedrive", None, &excluded));
        assert!(should_exclude_entry("Edge", None, &excluded));
        assert!(!should_exclude_entry("Firefox", None, &excluded));
    }
}
