use std::ffi::OsStr;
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

impl AutostartManager for WindowsAutostartManager {
    fn enable(&self, exe_path: &Path) -> Result<(), PlatformError> {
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

        let command = format!("\"{}\" --daemon", exe_path.display());
        let wide: Vec<u16> = OsStr::new(&command)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let bytes: Vec<u8> = wide.iter().flat_map(|u| u.to_le_bytes()).collect();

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
