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

        let tokens: Vec<&str> = if trimmed == "+" {
            vec!["+"]
        } else {
            let mut raw_parts: Vec<&str> = trimmed.split('+').map(str::trim).collect();
            if raw_parts.len() >= 3
                && raw_parts[raw_parts.len() - 1].is_empty()
                && raw_parts[raw_parts.len() - 2].is_empty()
            {
                raw_parts.truncate(raw_parts.len() - 2);
                raw_parts.push("+");
            }
            raw_parts
        };

        for part in tokens {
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

    /// Formats the specification into a canonical, human-readable label
    /// such as `"Alt+Space"`, `"Alt+Muhenkan"`, or `"Ctrl+Shift+K"`.
    pub fn display_label(&self) -> String {
        let mut parts = Vec::with_capacity(5);
        if self.ctrl {
            parts.push("Ctrl");
        }
        if self.alt {
            parts.push("Alt");
        }
        if self.shift {
            parts.push("Shift");
        }
        if self.win {
            parts.push("Win");
        }
        parts.push(self.key.as_str());
        parts.join("+")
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
        "muhenkan" | "nonconvert" => "Muhenkan".to_string(),
        "henkan" | "convert" => "Henkan".to_string(),
        "kana" => "Kana".to_string(),
        "plus" | "+" | "=" => "=".to_string(),
        "minus" | "-" => "-".to_string(),
        "comma" | "," => ",".to_string(),
        "period" | "." => ".".to_string(),
        "slash" | "/" => "/".to_string(),
        "backslash" | "\\" => "\\".to_string(),
        "semicolon" | ";" => ";".to_string(),
        "quote" | "'" => "'".to_string(),
        "backquote" | "grave" | "`" => "`".to_string(),
        "pause" => "Pause".to_string(),
        "printscreen" | "prtsc" | "snapshot" => "PrintScreen".to_string(),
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

    fn open_url_or_path(&self, _target: &str) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "open_url_or_path is not supported on this platform".to_string(),
        ))
    }

    fn open_text_file(&self, _path: &Path) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "open_text_file is not supported on this platform".to_string(),
        ))
    }

    fn set_clipboard_text(&self, _text: &str) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "set_clipboard_text is not supported on this platform".to_string(),
        ))
    }

    fn lock_workstation(&self, ) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "lock_workstation is not supported on this platform".to_string(),
        ))
    }

    fn sleep_system(&self) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "sleep_system is not supported on this platform".to_string(),
        ))
    }

    /// Initiates an OS system restart.
    fn restart_system(&self) -> Result<(), crate::error::PlatformError> {
        Err(crate::error::PlatformError::Unsupported("restart_system".to_string()))
    }

    /// Initiates an OS system shutdown.
    fn shutdown_system(&self) -> Result<(), crate::error::PlatformError> {
        Err(crate::error::PlatformError::Unsupported("shutdown_system".to_string()))
    }

    /// Signs out the current interactive Windows session.
    fn sign_out(&self) -> Result<(), crate::error::PlatformError> {
        Err(crate::error::PlatformError::Unsupported("sign_out".to_string()))
    }

    /// Empties the Windows Recycle Bin without blocking UI progress dialogs.
    fn empty_recycle_bin(&self) -> Result<(), crate::error::PlatformError> {
        Err(crate::error::PlatformError::Unsupported("empty_recycle_bin".to_string()))
    }
}

/// Performs OS-specific window and IME control.
pub trait WindowHelper: Send + Sync {
    fn turn_off_ime(&self, window_handle: RawWindowHandle);
    fn force_foreground(&self, window_handle: RawWindowHandle);
    fn allow_set_foreground(&self, pid: u32);
    fn configure_tool_window(&self, window_handle: RawWindowHandle);

    fn position_on_monitor(
        &self,
        _window_handle: RawWindowHandle,
        _logical_width: f32,
        _logical_height: f32,
        _policy: kasumi_core::MonitorPolicy,
    ) {
    }

    fn is_window_foreground(&self, _window_handle: RawWindowHandle) -> bool {
        true
    }

    fn is_pid_foreground(&self, _pid: u32) -> bool {
        true
    }

    /// Returns `Some(true)` if the active window currently has a non-empty IME composition string.
    fn active_ime_composing(&self) -> Option<bool> {
        None
    }

    /// Returns `Some(true)` when the OS user preference selects Light app mode (`AppsUseLightTheme != 0`).
    fn is_system_light_theme(&self) -> Option<bool> {
        None
    }

    /// Synchronizes window DWM dark/light frame attributes with the active Kasumi theme.
    fn sync_window_theme(&self, _is_light: bool) {}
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
    /// Open the settings window.
    OpenSettings,
    /// Trigger an immediate application index rebuild.
    RebuildIndex,
    /// Open the configuration file (`config.toml`) in the default editor.
    OpenConfig,
    /// Reload configuration from `config.toml`.
    ReloadConfig,
    /// Toggle OS login autostart registration.
    ToggleAutostart,
    /// Check for updates or apply an already-discovered update.
    CheckOrApplyUpdate,
    /// Exit the Kasumi daemon cleanly.
    Exit,
}

/// Dynamic state reflected in the system tray tooltip and context menu.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TrayMenuState {
    pub hotkey_label: String,
    pub hotkey_conflict: bool,
    pub autostart_enabled: bool,
    pub is_scanning: bool,
    pub version: String,
    pub available_update: Option<String>,
}

/// Handle returned by [`TrayIcon::start`] to remove the tray icon and stop its event loop.
pub trait TrayHandle: Send {
    fn stop(&self);
    fn update_state(&self, _state: TrayMenuState) {}
    fn notify(&self, _title: &str, _body: &str, _is_warning: bool) {}
}

/// Manages a persistent system tray (notification area) icon and context menu.
pub trait TrayIcon: Send + Sync {
    fn start(
        &self,
        tooltip: &str,
        on_action: Box<dyn Fn(TrayAction) + Send + Sync>,
    ) -> Result<Box<dyn TrayHandle>, PlatformError>;
}

/// Checks for new Kasumi releases and applies verified self-updates.
pub trait Updater: Send + Sync {
    fn fetch_latest_release(
        &self,
        current_version: &str,
    ) -> Result<kasumi_core::ReleaseInfo, PlatformError>;

    fn download_and_spawn_update(
        &self,
        release: &kasumi_core::ReleaseInfo,
        current_exe: &Path,
    ) -> Result<(), PlatformError>;
}

/// Displays OS-native file and folder picker dialogs.
pub trait DialogHelper: Send + Sync {
    fn pick_folder(&self, title: &str) -> Result<Option<PathBuf>, PlatformError>;
}

/// Returns the sibling `<filename>.old` path used for portable self-update replacement.
pub(crate) fn old_executable_path(exe_path: &Path) -> PathBuf {
    let mut os = exe_path.as_os_str().to_os_string();
    os.push(".old");
    PathBuf::from(os)
}

pub(crate) fn cleanup_old_executable_at(exe_path: &Path) {
    let old_path = old_executable_path(exe_path);
    if old_path.is_file() {
        let _ = std::fs::remove_file(old_path);
    }
}

/// Silently deletes `<current_exe>.old` in the executable's directory if left behind
/// by a previous portable self-update.
pub fn cleanup_old_executable() {
    if let Ok(exe) = std::env::current_exe() {
        cleanup_old_executable_at(&exe);
    }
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
const DEFAULT_EXCLUDED_SUBSTRINGS: &[&str] = &["uninstall", "アンインストール"];
const DEFAULT_EXCLUDED_WORD_TOKENS: &[&str] = &["help", "readme", "manual", "documentation"];

/// Returns `true` if a discovered shortcut or application entry should be excluded
/// based on default filtering rules and user-configured exclusions.
pub fn should_exclude_entry(name: &str, path: Option<&Path>, user_excluded: &[String]) -> bool {
    if let Some(p) = path {
        if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
            let ext_lower = ext.to_ascii_lowercase();
            if DEFAULT_EXCLUDED_EXTENSIONS.contains(&ext_lower.as_str()) {
                return true;
            }
        }

        let path_str = p.to_string_lossy();
        if let Some(fname) = path_str
            .rsplit(|c| c == '/' || c == '\\')
            .find(|seg| !seg.is_empty())
        {
            let fname_lower = fname.to_ascii_lowercase();
            if fname_lower.ends_with(".exe")
                && (fname_lower.starts_with("unins") || fname_lower.starts_with("uninstall"))
            {
                return true;
            }
        }
    }

    let name_lower = name.trim().to_lowercase();
    for keyword in DEFAULT_EXCLUDED_SUBSTRINGS {
        if name_lower.contains(keyword) {
            return true;
        }
    }

    if name_lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| DEFAULT_EXCLUDED_WORD_TOKENS.contains(&tok))
    {
        return true;
    }

    if kasumi_core::matches_exclusion_rule(name, path, user_excluded) {
        return true;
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

    #[test]
    fn parse_jis_and_symbol_hotkeys_and_display_label() {
        let plus = HotkeySpec::parse("Ctrl++").expect("should parse Ctrl++");
        assert!(plus.ctrl);
        assert_eq!(plus.key, "=");
        assert_eq!(plus.display_label(), "Ctrl+=");

        let alt_plus = HotkeySpec::parse("Alt + +").expect("should parse Alt + +");
        assert!(alt_plus.alt);
        assert_eq!(alt_plus.key, "=");

        let muhenkan = HotkeySpec::parse("alt+nonconvert").expect("should parse nonconvert");
        assert_eq!(muhenkan.key, "Muhenkan");
        assert_eq!(muhenkan.display_label(), "Alt+Muhenkan");

        let henkan = HotkeySpec::parse("Ctrl+Shift+henkan").expect("should parse henkan");
        assert_eq!(henkan.display_label(), "Ctrl+Shift+Henkan");

        assert_eq!(HotkeySpec::parse("Alt+kana").unwrap().key, "Kana");
        assert_eq!(HotkeySpec::parse("Ctrl+minus").unwrap().key, "-");
        assert_eq!(HotkeySpec::parse("Ctrl+comma").unwrap().key, ",");
        assert_eq!(HotkeySpec::parse("Ctrl+period").unwrap().key, ".");
        assert_eq!(HotkeySpec::parse("Ctrl+slash").unwrap().key, "/");
        assert_eq!(HotkeySpec::parse("Ctrl+backslash").unwrap().key, "\\");
        assert_eq!(HotkeySpec::parse("Ctrl+semicolon").unwrap().key, ";");
        assert_eq!(HotkeySpec::parse("Ctrl+quote").unwrap().key, "'");
        assert_eq!(HotkeySpec::parse("Ctrl+grave").unwrap().key, "`");
        assert_eq!(HotkeySpec::parse("Ctrl+pause").unwrap().key, "Pause");
        assert_eq!(HotkeySpec::parse("Alt+prtsc").unwrap().key, "PrintScreen");
    }

    #[test]
    fn exclude_word_boundaries_and_uninstaller_exe() {
        assert!(!should_exclude_entry("AI Helper", None, &[]));
        assert!(!should_exclude_entry("Git Credential Helper", None, &[]));
        assert!(should_exclude_entry("User Manual", None, &[]));
        assert!(should_exclude_entry("API Documentation", None, &[]));
        assert!(should_exclude_entry(
            "Some App",
            Some(Path::new(r"C:\Program Files\SomeApp\unins000.exe")),
            &[]
        ));
        assert!(should_exclude_entry(
            "Some App",
            Some(Path::new(r"C:\Program Files\SomeApp\uninstall_helper.exe")),
            &[]
        ));
    }

    #[test]
    fn tray_menu_state_default_and_old_exe_cleanup() {
        let st = TrayMenuState::default();
        assert_eq!(st.available_update, None);

        let dir = std::env::temp_dir().join(format!("kasumi-old-exe-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let exe = dir.join("kasumi.exe");
        let old = old_executable_path(&exe);
        assert_eq!(old, dir.join("kasumi.exe.old"));

        std::fs::write(&exe, b"new").unwrap();
        std::fs::write(&old, b"old").unwrap();

        cleanup_old_executable_at(&exe);
        assert!(exe.exists());
        assert!(!old.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
