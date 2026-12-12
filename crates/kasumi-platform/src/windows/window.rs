use std::ffi::c_void;

use kasumi_core::MonitorPolicy;
use raw_window_handle::RawWindowHandle;
use windows::Win32::Foundation::{BOOL, HWND, POINT};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::Ime::{ImmGetContext, ImmReleaseContext, ImmSetOpenStatus};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, BringWindowToTop, GetCursorPos, GetForegroundWindow, GetWindowLongW,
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

            // Safe foreground-lock bypass: emit a single unassigned keyup input
            // instead of AttachThreadInput so a hung foreground app cannot freeze Kasumi.
            let input = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0xFF),
                        dwFlags: KEYEVENTF_KEYUP,
                        ..Default::default()
                    },
                },
            };
            let _ = SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(hwnd);
            let _ = BringWindowToTop(hwnd);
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

            let corner_pref: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&corner_pref as *const DWM_WINDOW_CORNER_PREFERENCE).cast::<c_void>(),
                std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            );
        }
    }

    fn position_on_monitor(
        &self,
        window_handle: RawWindowHandle,
        logical_width: f32,
        logical_height: f32,
        policy: MonitorPolicy,
    ) {
        let Some(hwnd) = extract_hwnd(window_handle) else {
            return;
        };

        unsafe {
            let hmon = match policy {
                MonitorPolicy::Cursor => {
                    let mut pt = POINT::default();
                    if GetCursorPos(&mut pt).is_ok() {
                        MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
                    } else {
                        MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY)
                    }
                }
                MonitorPolicy::ActiveWindow => {
                    let fg = GetForegroundWindow();
                    if !fg.0.is_null() && fg != hwnd {
                        MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST)
                    } else {
                        MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY)
                    }
                }
                MonitorPolicy::Primary => {
                    MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY)
                }
            };

            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
                return;
            }

            let mut dpi_x: u32 = 96;
            let mut dpi_y: u32 = 96;
            if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_err()
                || dpi_x == 0
            {
                dpi_x = 96;
            }
            let scale = (dpi_x as f32) / 96.0;

            let phys_w = (logical_width.max(1.0) * scale).round() as i32;
            let phys_h = (logical_height.max(1.0) * scale).round() as i32;
            let work = mi.rcWork;
            let work_w = (work.right - work.left).max(1);
            let work_h = (work.bottom - work.top).max(1);

            let x = (work.left + (work_w - phys_w) / 2).max(work.left);
            let max_y = (work.bottom - phys_h).max(work.top);
            let y = (work.top + ((work_h as f32) * 0.24).round() as i32).min(max_y);

            let _ = SetWindowPos(
                hwnd,
                None,
                x,
                y,
                phys_w,
                phys_h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
    }

    fn is_window_foreground(&self, window_handle: RawWindowHandle) -> bool {
        let Some(hwnd) = extract_hwnd(window_handle) else {
            return false;
        };
        unsafe { GetForegroundWindow() == hwnd }
    }

    fn is_pid_foreground(&self, pid: u32) -> bool {
        unsafe {
            let fg = GetForegroundWindow();
            if fg.0.is_null() {
                return false;
            }
            let mut fg_pid: u32 = 0;
            let _ = GetWindowThreadProcessId(fg, Some(&mut fg_pid));
            fg_pid == pid
        }
    }

    fn active_ime_composing(&self) -> Option<bool> {
        use windows::Win32::UI::Input::Ime::{
            ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext, GCS_COMPSTR,
        };
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.0.is_null() {
                return None;
            }
            let himc = ImmGetContext(hwnd);
            if himc.is_invalid() {
                return Some(false);
            }
            let byte_len = ImmGetCompositionStringW(himc, GCS_COMPSTR, None, 0);
            let _ = ImmReleaseContext(hwnd, himc);
            Some(byte_len > 0)
        }
    }

    fn is_system_light_theme(&self) -> Option<bool> {
        use std::ffi::c_void;
        use std::mem::size_of;
        use windows::core::w;
        use windows::Win32::System::Registry::{
            RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD,
        };

        unsafe {
            let mut val: u32 = 0;
            let mut pcb: u32 = size_of::<u32>() as u32;
            let status = RegGetValueW(
                HKEY_CURRENT_USER,
                w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
                w!("AppsUseLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some((&mut val as *mut u32).cast::<c_void>()),
                Some(&mut pcb),
            );
            if status.is_ok() {
                Some(val != 0)
            } else {
                None
            }
        }
    }

    fn sync_window_theme(&self, is_light: bool) {
        use std::ffi::c_void;
        use std::mem::size_of;
        use windows::Win32::Foundation::BOOL;
        use windows::Win32::Graphics::Dwm::{
            DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE,
        };
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

        unsafe {
            let hwnd = GetForegroundWindow();
            if !hwnd.0.is_null() {
                let use_dark = BOOL::from(!is_light);
                let _ = DwmSetWindowAttribute(
                    hwnd,
                    DWMWA_USE_IMMERSIVE_DARK_MODE,
                    (&use_dark as *const BOOL).cast::<c_void>(),
                    size_of::<BOOL>() as u32,
                );
            }
        }
    }
}
