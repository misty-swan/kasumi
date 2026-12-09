use std::ffi::c_void;

use raw_window_handle::RawWindowHandle;
use windows::Win32::Foundation::{BOOL, HWND};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::Ime::{ImmGetContext, ImmReleaseContext, ImmSetOpenStatus};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, GetForegroundWindow, GetWindowLongW,
    GetWindowThreadProcessId, IsIconic, SetForegroundWindow, SetWindowLongW, SetWindowPos,
    ShowWindow, GWL_EXSTYLE, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE,
    SWP_NOSIZE, SWP_NOZORDER, SWP_SHOWWINDOW, SW_RESTORE, SW_SHOW, WS_EX_APPWINDOW,
    WS_EX_TOOLWINDOW,
};

use crate::traits::WindowHelper;

/// Windows implementation of [`WindowHelper`] providing IME control, foreground
/// activation, and taskbar-hidden tool window styling.
#[derive(Debug, Default)]
pub struct WindowsWindowHelper;

impl WindowsWindowHelper {
    pub fn new() -> Self {
        Self
    }
}

fn extract_hwnd(window_handle: RawWindowHandle) -> Option<HWND> {
    match window_handle {
        RawWindowHandle::Win32(handle) => Some(HWND(handle.hwnd.get() as *mut c_void)),
        _ => {
            tracing::warn!("expected Win32 RawWindowHandle, received non-Win32 handle");
            None
        }
    }
}

impl WindowHelper for WindowsWindowHelper {
    fn turn_off_ime(&self, window_handle: RawWindowHandle) {
        let Some(hwnd) = extract_hwnd(window_handle) else {
            return;
        };

        unsafe {
            let himc = ImmGetContext(hwnd);
            if !himc.is_invalid() {
                let _ = ImmSetOpenStatus(himc, BOOL(0));
                let _ = ImmReleaseContext(hwnd, himc);
            }
        }
    }

    fn force_foreground(&self, window_handle: RawWindowHandle) {
        let Some(hwnd) = extract_hwnd(window_handle) else {
            return;
        };

        unsafe {
            let cmd = if IsIconic(hwnd).as_bool() {
                SW_RESTORE
            } else {
                SW_SHOW
            };
            let _ = ShowWindow(hwnd, cmd);
            let _ = SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );

            // Fast path: try direct SetForegroundWindow first.
            if SetForegroundWindow(hwnd).as_bool() {
                let _ = BringWindowToTop(hwnd);
                return;
            }

            // Fallback: temporarily attach input queue to the current foreground
            // thread so Windows permits foreground activation from a hotkey-triggered UI.
            let fg_hwnd = GetForegroundWindow();
            if !fg_hwnd.0.is_null() && fg_hwnd != hwnd {
                let current_tid = GetCurrentThreadId();
                let fg_tid = GetWindowThreadProcessId(fg_hwnd, None);
                if fg_tid != 0 && fg_tid != current_tid {
                    let attached = AttachThreadInput(current_tid, fg_tid, true).as_bool();
                    let _ = BringWindowToTop(hwnd);
                    let _ = SetForegroundWindow(hwnd);
                    if attached {
                        let _ = AttachThreadInput(current_tid, fg_tid, false);
                    }
                    return;
                }
            }

            let _ = BringWindowToTop(hwnd);
            let _ = SetForegroundWindow(hwnd);
        }
    }

    fn allow_set_foreground(&self, pid: u32) {
        unsafe {
            if let Err(err) = AllowSetForegroundWindow(pid) {
                tracing::debug!("AllowSetForegroundWindow({pid}) failed: {err}");
            }
        }
    }

    fn configure_tool_window(&self, window_handle: RawWindowHandle) {
        let Some(hwnd) = extract_hwnd(window_handle) else {
            return;
        };

        unsafe {
            let current = GetWindowLongW(hwnd, GWL_EXSTYLE);
            let updated = (current | (WS_EX_TOOLWINDOW.0 as i32)) & !(WS_EX_APPWINDOW.0 as i32);
            if updated != current {
                SetWindowLongW(hwnd, GWL_EXSTYLE, updated);
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
                );
            }
        }
    }
}
