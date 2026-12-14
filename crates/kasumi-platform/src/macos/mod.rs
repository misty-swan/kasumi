//! macOS platform integration stubs (Tier 2 / v0.2+).
//!
//! v0.1 targets Windows first; this module provides compile-ready stubs so the
//! platform abstraction stays OS-agnostic while documenting the planned macOS APIs:
//! - App discovery: scan `.app` bundles under `/Applications`, `/System/Applications`,
//!   and `~/Applications`, reading `Info.plist` (`CFBundleDisplayName`, `CFBundleName`,
//!   `CFBundleIdentifier`).
//! - Icon extraction: `NSWorkspace::iconForFile:` rendered to 64x64 PNG.
//! - App launching: `NSWorkspace::openApplicationAtURL:configuration:completionHandler:`.
//! - Global hotkey: Carbon `RegisterEventHotKey` (does not require Accessibility permission).
//! - Window control: `NSPanel` configured with `nonactivatingPanel` and `canJoinAllSpaces`.
//! - IME control: Text Input Source Services
//!   (`TISCopyCurrentASCIICapableKeyboardInputSource` / `TISSelectInputSource`).
//! - Autostart: `SMAppService` (macOS 13+) or a user LaunchAgent plist.

use std::path::{Path, PathBuf};

use kasumi_core::AppEntry;
use raw_window_handle::RawWindowHandle;

use crate::error::PlatformError;
use crate::traits::{
    AppLauncher, AppScanner, AutostartManager, DialogHelper, HotkeyHandle, HotkeyListener,
    HotkeySpec, IconExtractor, TrayAction, TrayHandle, TrayIcon, Updater, WindowHelper,
};

/// Stub application scanner for macOS.
///
/// Future implementation will walk `/Applications`, `/System/Applications`,
/// `~/Applications`, and any `extra_dirs` to parse `.app/Contents/Info.plist`.
#[derive(Debug, Default)]
pub struct MacosAppScanner;

impl MacosAppScanner {
    pub fn new() -> Self {
        Self
    }
}

impl AppScanner for MacosAppScanner {
    fn scan_apps(&self, _extra_dirs: &[PathBuf]) -> Result<Vec<AppEntry>, PlatformError> {
        tracing::warn!("MacosAppScanner::scan_apps is not implemented in v0.1");
        Ok(Vec::new())
    }

    fn watch_dirs(&self, extra_dirs: &[PathBuf]) -> Vec<PathBuf> {
        let mut dirs = vec![
            PathBuf::from("/Applications"),
            PathBuf::from("/System/Applications"),
        ];
        if let Some(home) = std::env::var_os("HOME") {
            dirs.push(PathBuf::from(home).join("Applications"));
        }
        dirs.extend(extra_dirs.iter().cloned());
        dirs
    }
}

/// Stub icon extractor for macOS.
///
/// Future implementation will use `NSWorkspace::iconForFile:` and convert
/// the resulting `NSImage` bitmap to PNG at the requested `size`.
#[derive(Debug, Default)]
pub struct MacosIconExtractor;

impl MacosIconExtractor {
    pub fn new() -> Self {
        Self
    }
}

impl IconExtractor for MacosIconExtractor {
    fn extract_png(
        &self,
        _entry: &AppEntry,
        _size: u32,
    ) -> Result<Option<Vec<u8>>, PlatformError> {
        tracing::warn!("MacosIconExtractor::extract_png is not implemented in v0.1");
        Ok(None)
    }
}

/// Stub application launcher for macOS.
///
/// Future implementation will launch `.app` bundles via
/// `NSWorkspace::openApplicationAtURL:configuration:completionHandler:` and
/// reveal bundles in Finder via `NSWorkspace::activateFileViewerSelectingURLs:`.
#[derive(Debug, Default)]
pub struct MacosAppLauncher;

impl MacosAppLauncher {
    pub fn new() -> Self {
        Self
    }
}

impl AppLauncher for MacosAppLauncher {
    fn launch(&self, _entry: &AppEntry, _elevated: bool) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "MacosAppLauncher::launch is not implemented in v0.1".to_string(),
        ))
    }

    fn open_install_dir(&self, _entry: &AppEntry) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "MacosAppLauncher::open_install_dir is not implemented in v0.1".to_string(),
        ))
    }
}

/// Stub window and IME helper for macOS.
///
/// Future implementation will:
/// - Switch to an ASCII-capable input source via `TISCopyCurrentASCIICapableKeyboardInputSource`
///   and `TISSelectInputSource`.
/// - Configure `NSPanel` with `nonactivatingPanel` and `canJoinAllSpaces` so the
///   launcher can overlay full-screen apps without switching Spaces.
#[derive(Debug, Default)]
pub struct MacosWindowHelper;

impl MacosWindowHelper {
    pub fn new() -> Self {
        Self
    }
}

impl WindowHelper for MacosWindowHelper {
    fn turn_off_ime(&self, _window_handle: RawWindowHandle) {
        tracing::debug!("MacosWindowHelper::turn_off_ime is a no-op stub in v0.1");
    }

    fn force_foreground(&self, _window_handle: RawWindowHandle) {
        tracing::debug!("MacosWindowHelper::force_foreground is a no-op stub in v0.1");
    }

    fn allow_set_foreground(&self, _pid: u32) {
        tracing::debug!("MacosWindowHelper::allow_set_foreground is a no-op stub in v0.1");
    }

    fn configure_tool_window(&self, _window_handle: RawWindowHandle) {
        tracing::debug!("MacosWindowHelper::configure_tool_window is a no-op stub in v0.1");
    }
}

/// Handle for a stub macOS hotkey registration.
pub struct MacosHotkeyHandle;

impl HotkeyHandle for MacosHotkeyHandle {
    fn stop(&self) {
        tracing::debug!("MacosHotkeyHandle::stop is a no-op stub in v0.1");
    }
}

/// Stub global hotkey listener for macOS.
///
/// Future implementation will use Carbon `RegisterEventHotKey` so global
/// shortcuts work without requiring Accessibility permissions.
#[derive(Debug, Default)]
pub struct MacosHotkeyListener;

impl MacosHotkeyListener {
    pub fn new() -> Self {
        Self
    }
}

impl HotkeyListener for MacosHotkeyListener {
    fn listen(
        &self,
        _hotkey: HotkeySpec,
        _on_trigger: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn HotkeyHandle>, PlatformError> {
        Err(PlatformError::Unsupported(
            "MacosHotkeyListener::listen is not implemented in v0.1".to_string(),
        ))
    }
}

/// Stub autostart manager for macOS.
///
/// Future implementation will register a Login Item via `SMAppService` or a
/// user LaunchAgent plist under `~/Library/LaunchAgents`.
#[derive(Debug, Default)]
pub struct MacosAutostartManager;

impl MacosAutostartManager {
    pub fn new() -> Self {
        Self
    }
}

impl AutostartManager for MacosAutostartManager {
    fn enable(&self, _exe_path: &Path) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "MacosAutostartManager::enable is not implemented in v0.1".to_string(),
        ))
    }

    fn disable(&self) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "MacosAutostartManager::disable is not implemented in v0.1".to_string(),
        ))
    }

    fn is_enabled(&self) -> Result<bool, PlatformError> {
        Ok(false)
    }
}

/// Handle for a stub macOS system tray icon.
pub struct MacosTrayHandle;

impl TrayHandle for MacosTrayHandle {
    fn stop(&self) {
        tracing::debug!("MacosTrayHandle::stop is a no-op stub in v0.1");
    }
}

/// Stub system tray icon for macOS (planned via `NSStatusBar` in v0.2+).
#[derive(Debug, Default)]
pub struct MacosTrayIcon;

impl MacosTrayIcon {
    pub fn new() -> Self {
        Self
    }
}

impl TrayIcon for MacosTrayIcon {
    fn start(
        &self,
        _tooltip: &str,
        _on_action: Box<dyn Fn(TrayAction) + Send + Sync>,
    ) -> Result<Box<dyn TrayHandle>, PlatformError> {
        tracing::debug!("MacosTrayIcon::start is a no-op stub in v0.1");
        Ok(Box::new(MacosTrayHandle))
    }
}

/// Stub updater for macOS.
#[derive(Debug, Default)]
pub struct MacosUpdater;

impl MacosUpdater {
    pub fn new() -> Self {
        Self
    }
}

impl Updater for MacosUpdater {
    fn fetch_latest_release(
        &self,
        _current_version: &str,
    ) -> Result<kasumi_core::ReleaseInfo, PlatformError> {
        Err(PlatformError::Unsupported(
            "MacosUpdater::fetch_latest_release is not implemented in v0.1".to_string(),
        ))
    }

    fn download_and_spawn_update(
        &self,
        _release: &kasumi_core::ReleaseInfo,
        _current_exe: &Path,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "MacosUpdater::download_and_spawn_update is not implemented in v0.1".to_string(),
        ))
    }
}

/// Stub dialog helper for macOS.
#[derive(Debug, Default)]
pub struct MacosDialogHelper;

impl MacosDialogHelper {
    pub fn new() -> Self {
        Self
    }
}

impl DialogHelper for MacosDialogHelper {
    fn pick_folder(&self, _title: &str) -> Result<Option<PathBuf>, PlatformError> {
        Err(PlatformError::Unsupported(
            "MacosDialogHelper::pick_folder is not implemented in v0.1".to_string(),
        ))
    }
}
