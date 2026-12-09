//! Windows process-level helpers: parent console attachment and single-instance mutex.

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::Threading::CreateMutexW;

use crate::error::PlatformError;

/// Attaches stdout/stderr to the parent console when a GUI-subsystem Windows binary
/// (`windows_subsystem = "windows"`) is launched from PowerShell or cmd.exe.
///
/// Does nothing when launched from Explorer, Start Menu, or login autostart where
/// no parent console exists.
pub fn attach_parent_console() {
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// RAII guard holding a Windows Named Mutex (`Local\...`) to prevent duplicate
/// daemon instances for the same user session.
#[derive(Debug)]
pub struct SingleInstanceGuard {
    handle: HANDLE,
}

// SAFETY: A Win32 mutex handle can be closed from any thread once ownership is transferred.
unsafe impl Send for SingleInstanceGuard {}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// Attempts to acquire a per-user Windows Named Mutex.
///
/// - Returns `Ok(Some(guard))` if this process is the sole active instance.
/// - Returns `Ok(None)` if another instance already holds the mutex.
pub fn try_acquire_single_instance(
    name: &str,
) -> Result<Option<SingleInstanceGuard>, PlatformError> {
    let sanitized: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mutex_name = format!("Local\\{sanitized}");
    let wide: Vec<u16> = mutex_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let handle = unsafe { CreateMutexW(None, false, PCWSTR(wide.as_ptr())) }
        .map_err(|e| PlatformError::Os(format!("CreateMutexW({mutex_name}) failed: {e}")))?;

    let last_err = unsafe { GetLastError() };
    if last_err == ERROR_ALREADY_EXISTS {
        unsafe {
            let _ = CloseHandle(handle);
        }
        return Ok(None);
    }

    Ok(Some(SingleInstanceGuard { handle }))
}
