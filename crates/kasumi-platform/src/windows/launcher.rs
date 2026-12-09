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

fn resolve_working_dir<'a>(exec_path: &'a Path, working_dir: Option<&'a Path>) -> Option<&'a Path> {
    if let Some(dir) = working_dir {
        if !dir.as_os_str().is_empty() && dir.is_dir() {
            return Some(dir);
        }
    }

    if exec_path.is_dir() {
        return Some(exec_path);
    }

    exec_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty() && parent.is_dir())
}

fn shell_execute(
    verb: PCWSTR,
    verb_label: &str,
    file: &Path,
    params: Option<&str>,
    working_dir: Option<&Path>,
) -> Result<(), PlatformError> {
    if file.as_os_str().is_empty() {
        return Err(PlatformError::Os(format!(
            "cannot execute '{verb_label}': target path is empty"
        )));
    }

    let file_wide = to_wide_null(file.as_os_str());
    let params_wide = params
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(|p| to_wide_null(OsStr::new(p)));
    let dir_wide = working_dir
        .filter(|d| !d.as_os_str().is_empty() && d.is_dir())
        .map(|d| to_wide_null(d.as_os_str()));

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

    unsafe { ShellExecuteExW(&mut info) }.map_err(|err| {
        PlatformError::Os(format!(
            "ShellExecuteExW('{verb_label}', '{}') failed: {err}",
            file.display()
        ))
    })
}

fn activate_store_app(aumid: &str, args: Option<&str>) -> Result<(), PlatformError> {
    let aumid = aumid.trim();
    if aumid.is_empty() {
        return Err(PlatformError::Os(
            "cannot activate Store app: AUMID is empty".to_string(),
        ));
    }

    let _com = ComGuard::init_sta()?;
    let aumid_wide = to_wide_null(OsStr::new(aumid));
    let args_wide = args
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| to_wide_null(OsStr::new(s)));

    let manager: IApplicationActivationManager =
        unsafe { CoCreateInstance(&ApplicationActivationManager, None, CLSCTX_ALL) }.map_err(
            |err| {
                PlatformError::Os(format!(
                    "CoCreateInstance(ApplicationActivationManager) failed: {err}"
                ))
            },
        )?;

    let _pid = unsafe {
        manager.ActivateApplication(
            PCWSTR(aumid_wide.as_ptr()),
            args_wide
                .as_ref()
                .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
            AO_NONE,
        )
    }
    .map_err(|err| PlatformError::Os(format!("ActivateApplication('{aumid}') failed: {err}")))?;

    Ok(())
}

impl AppLauncher for WindowsAppLauncher {
    fn launch(&self, entry: &AppEntry, elevated: bool) -> Result<(), PlatformError> {
        let aumid = entry
            .aumid
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if entry.source == AppSource::StoreApp || (entry.exec_path.is_none() && aumid.is_some()) {
            if let Some(aumid) = aumid {
                if elevated {
                    tracing::debug!(
                        "elevated launch is not supported for Store app '{aumid}'; launching normally"
                    );
                }
                return activate_store_app(aumid, entry.launch_args.as_deref());
            }
        }

        let exec_path = entry
            .exec_path
            .as_deref()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| {
                PlatformError::Os(format!(
                    "application '{}' has neither a valid exec_path nor aumid",
                    entry.name
                ))
            })?;

        let working_dir = resolve_working_dir(exec_path, entry.working_dir.as_deref());
        let (verb, verb_label) = if elevated {
            (w!("runas"), "runas")
        } else {
            (w!("open"), "open")
        };

        shell_execute(
            verb,
            verb_label,
            exec_path,
            entry.launch_args.as_deref(),
            working_dir,
        )
        .map_err(|err| {
            PlatformError::Os(format!(
                "failed to launch '{}' ({}): {err}",
                entry.name,
                exec_path.display()
            ))
        })
    }

    fn open_install_dir(&self, entry: &AppEntry) -> Result<(), PlatformError> {
        let dir = entry
            .exec_path
            .as_deref()
            .filter(|p| !p.as_os_str().is_empty())
            .and_then(|p| {
                if p.is_dir() {
                    Some(p)
                } else {
                    p.parent()
                        .filter(|parent| !parent.as_os_str().is_empty() && parent.is_dir())
                }
            })
            .or_else(|| {
                entry
                    .working_dir
                    .as_deref()
                    .filter(|d| !d.as_os_str().is_empty() && d.is_dir())
            })
            .ok_or_else(|| {
                if entry.source == AppSource::StoreApp {
                    PlatformError::Unsupported(format!(
                        "Store app '{}' does not expose a local install directory",
                        entry.name
                    ))
                } else {
                    PlatformError::Unsupported(format!(
                        "cannot determine an existing install directory for '{}'",
                        entry.name
                    ))
                }
            })?;

        shell_execute(w!("open"), "open", dir, None, None).map_err(|err| {
            PlatformError::Os(format!(
                "failed to open install directory '{}' for '{}': {err}",
                dir.display(),
                entry.name
            ))
        })
    }
}
