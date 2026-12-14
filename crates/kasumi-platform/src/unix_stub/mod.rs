//! Development and test stub implementations for non-Windows, non-macOS Unix platforms (e.g. Linux).
//!
//! All implementations in this module are safe no-ops or in-memory mocks that never panic,
//! enabling compilation and unit/integration testing on Linux development machines.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use kasumi_core::AppEntry;
use raw_window_handle::RawWindowHandle;

use crate::error::PlatformError;
use crate::traits::{
    AppLauncher, AppScanner, AutostartManager, DialogHelper, HotkeyHandle, HotkeyListener,
    HotkeySpec, IconExtractor, TrayAction, TrayHandle, TrayIcon, Updater, WindowHelper,
};

/// Safe stub application scanner for Linux / Unix development environments.
#[derive(Debug, Default)]
pub struct UnixStubScanner;

impl UnixStubScanner {
    pub fn new() -> Self {
        Self
    }
}

impl AppScanner for UnixStubScanner {
    fn scan_apps(&self, extra_dirs: &[PathBuf]) -> Result<Vec<AppEntry>, PlatformError> {
        tracing::debug!(
            extra_dir_count = extra_dirs.len(),
            "UnixStubScanner::scan_apps returning empty list"
        );
        Ok(Vec::new())
    }

    fn watch_dirs(&self, extra_dirs: &[PathBuf]) -> Vec<PathBuf> {
        let mut dirs = Vec::new();
        let system_apps = PathBuf::from("/usr/share/applications");
        if system_apps.is_dir() {
            dirs.push(system_apps);
        }
        if let Some(home) = std::env::var_os("HOME") {
            let user_apps = PathBuf::from(home).join(".local/share/applications");
            if user_apps.is_dir() {
                dirs.push(user_apps);
            }
        }
        dirs.extend(extra_dirs.iter().cloned());
        dirs
    }
}

/// Safe stub icon extractor for Linux / Unix development environments.
#[derive(Debug, Default)]
pub struct UnixStubIconExtractor;

impl UnixStubIconExtractor {
    pub fn new() -> Self {
        Self
    }
}

impl IconExtractor for UnixStubIconExtractor {
    fn extract_png(
        &self,
        _entry: &AppEntry,
        _size: u32,
    ) -> Result<Option<Vec<u8>>, PlatformError> {
        Ok(None)
    }
}

/// Safe stub application launcher for Linux / Unix development environments.
#[derive(Debug, Default)]
pub struct UnixStubLauncher;

impl UnixStubLauncher {
    pub fn new() -> Self {
        Self
    }
}

impl AppLauncher for UnixStubLauncher {
    fn launch(&self, _entry: &AppEntry, elevated: bool) -> Result<(), PlatformError> {
        tracing::info!(
            elevated,
            "UnixStubLauncher::launch called on unsupported platform"
        );
        Err(PlatformError::Unsupported(
            "UnixStubLauncher::launch is a development stub".to_string(),
        ))
    }

    fn open_install_dir(&self, _entry: &AppEntry) -> Result<(), PlatformError> {
        tracing::info!("UnixStubLauncher::open_install_dir called on unsupported platform");
        Err(PlatformError::Unsupported(
            "UnixStubLauncher::open_install_dir is a development stub".to_string(),
        ))
    }

    fn open_url_or_path(&self, target: &str) -> Result<(), PlatformError> {
        tracing::info!(target, "UnixStubLauncher::open_url_or_path (stub)");
        Ok(())
    }

    fn open_text_file(&self, path: &Path) -> Result<(), PlatformError> {
        tracing::info!(path = %path.display(), "UnixStubLauncher::open_text_file (stub)");
        Ok(())
    }

    fn set_clipboard_text(&self, text: &str) -> Result<(), PlatformError> {
        tracing::debug!(len = text.len(), "UnixStubLauncher::set_clipboard_text (stub)");
        Ok(())
    }
}

/// Safe stub window and IME helper for Linux / Unix development environments.
#[derive(Debug, Default)]
pub struct UnixStubWindowHelper;

impl UnixStubWindowHelper {
    pub fn new() -> Self {
        Self
    }
}

impl WindowHelper for UnixStubWindowHelper {
    fn turn_off_ime(&self, _window_handle: RawWindowHandle) {
        tracing::debug!("UnixStubWindowHelper::turn_off_ime (no-op)");
    }

    fn force_foreground(&self, _window_handle: RawWindowHandle) {
        tracing::debug!("UnixStubWindowHelper::force_foreground (no-op)");
    }

    fn allow_set_foreground(&self, _pid: u32) {
        tracing::debug!("UnixStubWindowHelper::allow_set_foreground (no-op)");
    }

    fn configure_tool_window(&self, _window_handle: RawWindowHandle) {
        tracing::debug!("UnixStubWindowHelper::configure_tool_window (no-op)");
    }
}

/// Handle for a stub Unix hotkey registration.
pub struct UnixStubHotkeyHandle {
    stopped: AtomicBool,
}

impl HotkeyHandle for UnixStubHotkeyHandle {
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        tracing::debug!("UnixStubHotkeyHandle::stop called");
    }
}

/// Safe stub global hotkey listener for Linux / Unix development environments.
#[derive(Debug, Default)]
pub struct UnixStubHotkeyListener;

impl UnixStubHotkeyListener {
    pub fn new() -> Self {
        Self
    }
}

impl HotkeyListener for UnixStubHotkeyListener {
    fn listen(
        &self,
        hotkey: HotkeySpec,
        _on_trigger: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn HotkeyHandle>, PlatformError> {
        tracing::debug!(?hotkey, "UnixStubHotkeyListener::listen registered stub handle");
        Ok(Box::new(UnixStubHotkeyHandle {
            stopped: AtomicBool::new(false),
        }))
    }
}

/// In-memory stub autostart manager for Linux / Unix development and testing.
#[derive(Debug, Default)]
pub struct UnixStubAutostartManager {
    enabled: AtomicBool,
}

impl UnixStubAutostartManager {
    pub fn new() -> Self {
        Self {
            enabled: AtomicBool::new(false),
        }
    }
}

impl AutostartManager for UnixStubAutostartManager {
    fn enable(&self, exe_path: &Path) -> Result<(), PlatformError> {
        tracing::debug!(path = %exe_path.display(), "UnixStubAutostartManager::enable (in-memory)");
        self.enabled.store(true, Ordering::SeqCst);
        Ok(())
    }

    fn disable(&self) -> Result<(), PlatformError> {
        tracing::debug!("UnixStubAutostartManager::disable (in-memory)");
        self.enabled.store(false, Ordering::SeqCst);
        Ok(())
    }

    fn is_enabled(&self) -> Result<bool, PlatformError> {
        Ok(self.enabled.load(Ordering::SeqCst))
    }
}

/// Handle for a stub Unix system tray icon.
pub struct UnixStubTrayHandle {
    stopped: AtomicBool,
}

impl TrayHandle for UnixStubTrayHandle {
    fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        tracing::debug!("UnixStubTrayHandle::stop called");
    }
}

/// Safe stub system tray icon for Linux / Unix development environments.
#[derive(Debug, Default)]
pub struct UnixStubTrayIcon;

impl UnixStubTrayIcon {
    pub fn new() -> Self {
        Self
    }
}

impl TrayIcon for UnixStubTrayIcon {
    fn start(
        &self,
        tooltip: &str,
        _on_action: Box<dyn Fn(TrayAction) + Send + Sync>,
    ) -> Result<Box<dyn TrayHandle>, PlatformError> {
        tracing::debug!(tooltip, "UnixStubTrayIcon::start registered stub handle");
        Ok(Box::new(UnixStubTrayHandle {
            stopped: AtomicBool::new(false),
        }))
    }
}

/// Safe stub updater for Linux / Unix development environments.
#[derive(Debug, Default)]
pub struct UnixStubUpdater;

impl UnixStubUpdater {
    pub fn new() -> Self {
        Self
    }
}

impl Updater for UnixStubUpdater {
    fn fetch_latest_release(
        &self,
        _current_version: &str,
    ) -> Result<kasumi_core::ReleaseInfo, PlatformError> {
        Err(PlatformError::Unsupported(
            "UnixStubUpdater::fetch_latest_release is a development stub".to_string(),
        ))
    }

    fn download_and_spawn_update(
        &self,
        _release: &kasumi_core::ReleaseInfo,
        _current_exe: &Path,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::Unsupported(
            "UnixStubUpdater::download_and_spawn_update is a development stub".to_string(),
        ))
    }
}

/// Safe stub dialog helper for Linux / Unix development environments.
#[derive(Debug, Default)]
pub struct UnixStubDialogHelper;

impl UnixStubDialogHelper {
    pub fn new() -> Self {
        Self
    }
}

impl DialogHelper for UnixStubDialogHelper {
    fn pick_folder(&self, title: &str) -> Result<Option<PathBuf>, PlatformError> {
        tracing::debug!(title, "UnixStubDialogHelper::pick_folder returning None");
        Ok(None)
    }
}
