use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use kasumi_core::{AppEntry, AppSource};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::{
    ApplicationActivationManager, IApplicationActivationManager, ShellExecuteExW, AO_NONE,
    SEE_MASK_FLAG_NO_UI, SHELLEXECUTEINFOW,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::error::PlatformError;
use crate::traits::AppLauncher;

/// Windows implementation of [`AppLauncher`] supporting Win32 executables/shortcuts
/// via `ShellExecuteExW` and Microsoft Store (UWP/MSIX) apps via
/// `IApplicationActivationManager::ActivateApplication`.
#[derive(Debug, Default)]
pub struct WindowsAppLauncher;

impl WindowsAppLauncher {
    pub fn new() -> Self {
        Self
    }
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init_sta() -> Result<Self, PlatformError> {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(PlatformError::Os(format!("CoInitializeEx failed: {hr:?}")))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn shell_execute(
    verb: PCWSTR,
    file: &Path,
    params: Option<&str>,
    working_dir: Option<&Path>,
) -> Result<(), PlatformError> {
    let file_wide = to_wide_null(file.as_os_str());
    let params_wide = params
        .filter(|p| !p.trim().is_empty())
        .map(|p| to_wide_null(OsStr::new(p)));
    let dir_wide = working_dir.map(|d| to_wide_null(d.as_os_str()));

    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI,
        lpVerb: verb,
        lpFile: PCWSTR(file_wide.as_ptr()),
        lpParameters: params_wide
            .as_ref()
            .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
        lpDirectory: dir_wide
            .as_ref()
            .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };

    unsafe { ShellExecuteExW(&mut info) }
        .map_err(|err| PlatformError::Os(format!("ShellExecuteExW failed: {err}")))
}

fn activate_store_app(aumid: &str) -> Result<(), PlatformError> {
    let _com = ComGuard::init_sta()?;
    let aumid_wide = to_wide_null(OsStr::new(aumid));

    let manager: IApplicationActivationManager =
        unsafe { CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_ALL) }.map_err(
            |err| {
                PlatformError::Os(format!(
                    "CoCreateInstance(ApplicationActivationManager) failed: {err}"
                ))
            },
        )?;

    let _pid = unsafe {
        manager.ActivateApplication(PCWSTR(aumid_wide.as_ptr()), PCWSTR::null(), AO_NONE)
    }
    .map_err(|err| PlatformError::Os(format!("ActivateApplication('{aumid}') failed: {err}")))?;

    Ok(())
}

impl AppLauncher for WindowsAppLauncher {
    fn launch(&self, entry: &AppEntry, elevated: bool) -> Result<(), PlatformError> {
        if entry.source == AppSource::StoreApp || (entry.exec_path.is_none() && entry.aumid.is_some())
        {
            if let Some(aumid) = entry.aumid.as_deref() {
                if elevated {
                    tracing::debug!(
                        "elevated launch is not supported for Store app '{aumid}'; launching normally"
                    );
                }
                return activate_store_app(aumid);
            }
        }

        let exec_path = entry.exec_path.as_deref().ok_or_else(|| {
            PlatformError::Os(format!(
                "application '{}' has neither exec_path nor aumid",
                entry.name
            ))
        })?;

        let verb = if elevated { w!("runas") } else { w!("open") };
        shell_execute(
            verb,
            exec_path,
            entry.launch_args.as_deref(),
            entry.working_dir.as_deref(),
        )
    }

    fn open_install_dir(&self, entry: &AppEntry) -> Result<(), PlatformError> {
        let dir = entry
            .exec_path
            .as_deref()
            .and_then(|p| {
                if p.is_dir() {
                    Some(p)
                } else {
                    p.parent().filter(|parent| !parent.as_os_str().is_empty())
                }
            })
            .or(entry.working_dir.as_deref())
            .ok_or_else(|| {
                PlatformError::Unsupported(format!(
                    "cannot determine install directory for '{}'",
                    entry.name
                ))
            })?;

        shell_execute(w!("open"), dir, None, None)
    }
}
