use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
    RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE,
    REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};

use crate::error::PlatformError;
use crate::traits::AutostartManager;

const RUN_SUBKEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const VALUE_NAME: PCWSTR = w!("Kasumi");

/// Windows login autostart manager using `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
#[derive(Debug, Default)]
pub struct WindowsAutostartManager;

impl WindowsAutostartManager {
    pub fn new() -> Self {
        Self
    }
}

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

fn strip_surrounding_quotes(units: &[u16]) -> &[u16] {
    const QUOTE: u16 = b'"' as u16;
    if units.len() >= 2 && units.first() == Some(&QUOTE) && units.last() == Some(&QUOTE) {
        &units[1..units.len() - 1]
    } else {
        units
    }
}

/// Formats `"<exe_path>" --daemon` as a null-terminated UTF-16LE byte buffer for `REG_SZ`.
///
/// Paths containing spaces are always enclosed in double quotes, and byte length is derived
/// directly from UTF-16 code units (including surrogate pairs and the trailing NUL terminator).
fn encode_run_command_bytes(exe_path: &Path) -> Result<Vec<u8>, PlatformError> {
    let raw_wide: Vec<u16> = exe_path.as_os_str().encode_wide().collect();
    let trimmed = strip_surrounding_quotes(&raw_wide);
    if trimmed.is_empty() {
        return Err(PlatformError::Os(
            "autostart executable path cannot be empty".to_string(),
        ));
    }
    if trimmed.contains(&(b'"' as u16)) {
        return Err(PlatformError::Os(format!(
            "autostart executable path contains an unexpected quote: {}",
            exe_path.display()
        )));
    }

    let suffix: Vec<u16> = "\" --daemon".encode_utf16().collect();
    let mut wide = Vec::with_capacity(1 + trimmed.len() + suffix.len() + 1);
    wide.push(b'"' as u16);
    wide.extend_from_slice(trimmed);
    wide.extend_from_slice(&suffix);
    wide.push(0);

    let byte_len = wide
        .len()
        .checked_mul(std::mem::size_of::<u16>())
        .ok_or_else(|| PlatformError::Os("autostart registry value is too large".to_string()))?;
    u32::try_from(byte_len).map_err(|_| {
        PlatformError::Os("autostart registry value exceeds u32 byte length".to_string())
    })?;

    let mut bytes = Vec::with_capacity(byte_len);
    for unit in wide {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    Ok(bytes)
}

impl AutostartManager for WindowsAutostartManager {
    fn enable(&self, exe_path: &Path) -> Result<(), PlatformError> {
        let bytes = encode_run_command_bytes(exe_path)?;

        let mut hkey = HKEY::default();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                RUN_SUBKEY,
                0,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut hkey,
                None,
            )
        };
        if status != ERROR_SUCCESS {
            return Err(PlatformError::Os(format!(
                "RegCreateKeyExW failed with error code {}",
                status.0
            )));
        }
        let _guard = RegKeyGuard(hkey);

        let status = unsafe { RegSetValueExW(hkey, VALUE_NAME, 0, REG_SZ, Some(&bytes)) };
        if status != ERROR_SUCCESS {
            return Err(PlatformError::Os(format!(
                "RegSetValueExW failed with error code {}",
                status.0
            )));
        }

        Ok(())
    }

    fn disable(&self) -> Result<(), PlatformError> {
        let mut hkey = HKEY::default();
        let status = unsafe {
            RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, 0, KEY_SET_VALUE, &mut hkey)
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if status != ERROR_SUCCESS {
            return Err(PlatformError::Os(format!(
                "RegOpenKeyExW failed with error code {}",
                status.0
            )));
        }
        let _guard = RegKeyGuard(hkey);

        let status = unsafe { RegDeleteValueW(hkey, VALUE_NAME) };
        if status == ERROR_SUCCESS || status == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(PlatformError::Os(format!(
                "RegDeleteValueW failed with error code {}",
                status.0
            )))
        }
    }

    fn is_enabled(&self) -> Result<bool, PlatformError> {
        let mut hkey = HKEY::default();
        let status = unsafe {
            RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, 0, KEY_QUERY_VALUE, &mut hkey)
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(false);
        }
        if status != ERROR_SUCCESS {
            return Err(PlatformError::Os(format!(
                "RegOpenKeyExW failed with error code {}",
                status.0
            )));
        }
        let _guard = RegKeyGuard(hkey);

        let mut value_type = REG_VALUE_TYPE::default();
        let mut data_len: u32 = 0;
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                VALUE_NAME,
                None,
                Some(&mut value_type),
                None,
                Some(&mut data_len),
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(false);
        }
        if status != ERROR_SUCCESS {
            return Err(PlatformError::Os(format!(
                "RegQueryValueExW failed with error code {}",
                status.0
            )));
        }

        Ok(value_type == REG_SZ && data_len > 2)
    }
}
