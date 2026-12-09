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
    should_exclude_entry, AppLauncher, AppScanner, AutostartManager, FileWatcher, HotkeyHandle,
    HotkeyListener, HotkeySpec, IconExtractor, WindowHelper,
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
