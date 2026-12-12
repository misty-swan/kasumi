//! OS abstraction layer for Kasumi.
//!
//! All platform-specific integrations are isolated behind the traits in [`traits`].
//! Consumers (`kasumi-daemon`, `kasumi-ui`) should obtain implementations via the
//! `default_*` factory functions in this crate root.

pub mod error;
pub mod traits;

#[cfg(windows)]
pub mod windows;

#[cfg(target_os = "macos")]
pub mod macos;

#[cfg(not(any(windows, target_os = "macos")))]
pub mod unix_stub;

use std::sync::Arc;

pub use error::PlatformError;
pub use traits::{
    cleanup_old_executable, should_exclude_entry, AppLauncher, AppScanner, AutostartManager,
    FileWatcher, HotkeyHandle, HotkeyListener, HotkeySpec, IconExtractor, TrayAction, TrayHandle,
    TrayIcon, TrayMenuState, Updater, WindowHelper,
};

/// Returns the default [`AppScanner`] for the current operating system.
pub fn default_scanner() -> Arc<dyn AppScanner> {
    #[cfg(windows)]
    {
        Arc::new(windows::WindowsAppScanner::new())
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacosAppScanner::new())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Arc::new(unix_stub::UnixStubScanner::new())
    }
}

/// Returns the default [`IconExtractor`] for the current operating system.
pub fn default_icon_extractor() -> Arc<dyn IconExtractor> {
    #[cfg(windows)]
    {
        Arc::new(windows::WindowsIconExtractor::new())
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacosIconExtractor::new())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Arc::new(unix_stub::UnixStubIconExtractor::new())
    }
}

/// Returns the default [`AppLauncher`] for the current operating system.
pub fn default_launcher() -> Arc<dyn AppLauncher> {
    #[cfg(windows)]
    {
        Arc::new(windows::WindowsAppLauncher::new())
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacosAppLauncher::new())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Arc::new(unix_stub::UnixStubLauncher::new())
    }
}

/// Returns the default [`WindowHelper`] for the current operating system.
pub fn default_window_helper() -> Arc<dyn WindowHelper> {
    #[cfg(windows)]
    {
        Arc::new(windows::WindowsWindowHelper::new())
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacosWindowHelper::new())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Arc::new(unix_stub::UnixStubWindowHelper::new())
    }
}

/// Returns the default [`HotkeyListener`] for the current operating system.
pub fn default_hotkey_listener() -> Arc<dyn HotkeyListener> {
    #[cfg(windows)]
    {
        Arc::new(windows::WindowsHotkeyListener::new())
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacosHotkeyListener::new())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Arc::new(unix_stub::UnixStubHotkeyListener::new())
    }
}

/// Returns the default [`AutostartManager`] for the current operating system.
pub fn default_autostart_manager() -> Arc<dyn AutostartManager> {
    #[cfg(windows)]
    {
        Arc::new(windows::WindowsAutostartManager::new())
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacosAutostartManager::new())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Arc::new(unix_stub::UnixStubAutostartManager::new())
    }
}

/// Returns the default [`TrayIcon`] for the current operating system.
pub fn default_tray_icon() -> Arc<dyn TrayIcon> {
    #[cfg(windows)]
    {
        Arc::new(windows::WindowsTrayIcon::new())
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacosTrayIcon::new())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Arc::new(unix_stub::UnixStubTrayIcon::new())
    }
}

/// Attaches stdout/stderr to the parent console on Windows GUI-subsystem builds
/// so CLI flags (`--help`, `--version`, `--enable-autostart`, etc.) still print
/// output when invoked from PowerShell or cmd.exe.
///
/// No-op on non-Windows platforms.
pub fn attach_parent_console() {
    #[cfg(windows)]
    {
        windows::attach_parent_console();
    }
}

/// RAII guard representing exclusive ownership of a single-instance daemon lock.
#[cfg(windows)]
pub use windows::SingleInstanceGuard;

/// RAII guard stub for non-Windows platforms.
#[cfg(not(windows))]
#[derive(Debug)]
pub struct SingleInstanceGuard;

/// Attempts to acquire a per-user single-instance lock for the given name.
///
/// Returns `Ok(Some(guard))` if this process is the only active instance, or
/// `Ok(None)` if another instance is already running.
pub fn try_acquire_single_instance(
    name: &str,
) -> Result<Option<SingleInstanceGuard>, PlatformError> {
    #[cfg(windows)]
    {
        windows::try_acquire_single_instance(name)
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        Ok(Some(SingleInstanceGuard))
    }
}

/// Returns the default [`Updater`] for the current operating system.
pub fn default_updater() -> Arc<dyn Updater> {
    #[cfg(windows)]
    {
        Arc::new(windows::WindowsUpdater::new())
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacosUpdater::new())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Arc::new(unix_stub::UnixStubUpdater::new())
    }
}


/// Cross-platform entry point to harden dynamic library search order on Windows.
pub fn harden_process_security() {
    #[cfg(windows)]
    {
        windows::harden_process_security();
    }
}

/// Cross-platform helper waiting up to `timeout_ms` for `pid` to exit during `--wait-pid` handoff.
pub fn wait_for_process_exit(pid: u32, timeout_ms: u32) {
    #[cfg(windows)]
    {
        windows::wait_for_process_exit(pid, timeout_ms);
    }
    #[cfg(not(windows))]
    {
        let _ = (pid, timeout_ms);
    }
}
