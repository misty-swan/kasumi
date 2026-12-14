use std::ffi::{c_void, OsString};
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::ERROR_CANCELLED;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
};
use windows::Win32::UI::Shell::{
    FileOpenDialog, IFileOpenDialog, FOS_FORCEFILESYSTEM, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
};

use crate::error::PlatformError;
use crate::traits::DialogHelper;

/// Windows native folder picker dialog backed by COM `IFileOpenDialog`.
#[derive(Debug, Default)]
pub struct WindowsDialogHelper;

impl WindowsDialogHelper {
    pub fn new() -> Self {
        Self
    }
}

struct ComInitGuard {
    should_uninit: bool,
}

impl ComInitGuard {
    fn initialize_sta() -> Result<Self, PlatformError> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) };
        if hr.is_ok() {
            Ok(Self {
                should_uninit: true,
            })
        } else {
            Err(PlatformError::Os(format!(
                "CoInitializeEx(STA) failed: {}",
                windows::core::Error::from(hr)
            )))
        }
    }
}

impl Drop for ComInitGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

struct CoTaskMemPwstr(PWSTR);

impl Drop for CoTaskMemPwstr {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(Some(self.0.0 as *const c_void));
            }
        }
    }
}

fn pick_folder_on_sta(title: &str) -> Result<Option<PathBuf>, PlatformError> {
    let _com_guard = ComInitGuard::initialize_sta()?;

    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).map_err(|err| {
                PlatformError::Os(format!("CoCreateInstance(FileOpenDialog) failed: {err}"))
            })?;

        let options = dialog
            .GetOptions()
            .map_err(|err| PlatformError::Os(format!("IFileOpenDialog::GetOptions failed: {err}")))?;
        dialog
            .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
            .map_err(|err| PlatformError::Os(format!("IFileOpenDialog::SetOptions failed: {err}")))?;

        if !title.is_empty() {
            let wide_title: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
            dialog
                .SetTitle(PCWSTR(wide_title.as_ptr()))
                .map_err(|err| PlatformError::Os(format!("IFileOpenDialog::SetTitle failed: {err}")))?;
        }

        if let Err(err) = dialog.Show(None) {
            if err.code() == ERROR_CANCELLED.to_hresult() {
                return Ok(None);
            }
            return Err(PlatformError::Os(format!("IFileOpenDialog::Show failed: {err}")));
        }

        let item = dialog
            .GetResult()
            .map_err(|err| PlatformError::Os(format!("IFileOpenDialog::GetResult failed: {err}")))?;

        let raw_path = item
            .GetDisplayName(SIGDN_FILESYSPATH)
            .map_err(|err| PlatformError::Os(format!("IShellItem::GetDisplayName failed: {err}")))?;
        let path_guard = CoTaskMemPwstr(raw_path);

        if path_guard.0.is_null() {
            return Err(PlatformError::Os(
                "IShellItem::GetDisplayName returned a null pointer".to_string(),
            ));
        }

        let os_path = OsString::from_wide(path_guard.0.as_wide());
        Ok(Some(PathBuf::from(os_path)))
    }
}

impl DialogHelper for WindowsDialogHelper {
    fn pick_folder(&self, title: &str) -> Result<Option<PathBuf>, PlatformError> {
        let owned_title = title.to_string();
        std::thread::Builder::new()
            .name("kasumi-sta-dialog".to_string())
            .spawn(move || pick_folder_on_sta(&owned_title))
            .map_err(|err| PlatformError::Os(format!("failed to spawn STA dialog thread: {err}")))?
            .join()
            .map_err(|_| PlatformError::Os("STA dialog thread panicked".to_string()))?
    }
}
