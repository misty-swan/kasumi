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

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub use error::PlatformError;
pub use traits::{
    cleanup_old_executable, should_exclude_entry, AppLauncher, AppScanner, AutostartManager,
    DialogHelper, FileWatcher, HotkeyHandle, HotkeyListener, HotkeySpec, IconExtractor,
    TrayAction, TrayHandle, TrayIcon, TrayMenuState, Updater, WindowHelper,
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

/// Returns the default [`DialogHelper`] for the current operating system.
pub fn default_dialog_helper() -> Arc<dyn DialogHelper> {
    #[cfg(windows)]
    {
        Arc::new(windows::WindowsDialogHelper::new())
    }
    #[cfg(target_os = "macos")]
    {
        Arc::new(macos::MacosDialogHelper::new())
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        Arc::new(unix_stub::UnixStubDialogHelper::new())
    }
}

/// Cross-platform entry point to harden dynamic library search order on Windows.
pub fn harden_process_security() {
    #[cfg(windows)]
    {
        windows::harden_process_security();
    }
}

/// Cross-platform helper to trim the current process working set on Windows.
///
/// No-op on non-Windows platforms.
pub fn trim_working_set() {
    #[cfg(windows)]
    {
        windows::trim_working_set();
    }
}

static ATOMIC_WRITE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Atomically writes `content` to `path` by writing and syncing a sibling temporary file
/// before replacing the destination.
pub fn atomic_write_file(path: &Path, content: &[u8]) -> Result<(), PlatformError> {
    let file_name = path.file_name().ok_or_else(|| {
        PlatformError::Io(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!("target path has no file name: {}", path.display()),
        ))
    })?;

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }

    let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp_name = file_name.to_os_string();
    tmp_name.push(format!(".tmp.{}.{seq}", std::process::id()));
    let tmp_path = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(tmp_name),
        _ => PathBuf::from(tmp_name),
    };

    let write_res = (|| -> std::io::Result<()> {
        let mut file = std::fs::File::create(&tmp_path)?;
        file.write_all(content)?;
        file.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err.into());
    }

    #[cfg(windows)]
    {
        windows::replace_file_atomic(&tmp_path, path)
    }

    #[cfg(not(windows))]
    {
        if let Err(err) = std::fs::rename(&tmp_path, path) {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err.into());
        }
        Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_file_creates_parent_and_overwrites_cleanly() {
        let root = std::env::temp_dir().join(format!(
            "kasumi-atomic-write-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);

        let target = root.join("nested").join("config.toml");
        atomic_write_file(&target, b"version = 1\n").expect("initial atomic write should succeed");
        assert_eq!(std::fs::read(&target).unwrap(), b"version = 1\n");

        atomic_write_file(&target, b"version = 2\n").expect("overwrite atomic write should succeed");
        assert_eq!(std::fs::read(&target).unwrap(), b"version = 2\n");

        let entries: Vec<_> = std::fs::read_dir(target.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0], "config.toml");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn atomic_write_file_rejects_path_without_filename() {
        let res = atomic_write_file(Path::new(""), b"data");
        assert!(res.is_err());

        let nonexistent_parent = std::env::temp_dir().join(format!(
            "kasumi-atomic-invalid-parent-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&nonexistent_parent);
        let invalid_target = nonexistent_parent.join("..");
        assert!(invalid_target.file_name().is_none());
        let res2 = atomic_write_file(&invalid_target, b"data");
        assert!(res2.is_err());
        assert!(
            !nonexistent_parent.exists(),
            "parent directory must not be created before validating file_name"
        );
    }
}
