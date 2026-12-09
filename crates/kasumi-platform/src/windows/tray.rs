use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Mutex, Once};
use std::thread::{self, JoinHandle};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconFromResourceEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, LoadIconW, PostMessageW, PostQuitMessage,
    RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow, SetWindowLongPtrW,
    TrackPopupMenu, TranslateMessage, GWLP_USERDATA, HICON, IDI_APPLICATION, IMAGE_FLAGS,
    MF_SEPARATOR, MF_STRING, MSG, SM_CXSMICON, SM_CYSMICON, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WM_APP, WM_CONTEXTMENU,
    WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NCCREATE, WM_NCDESTROY, WM_NULL, WM_RBUTTONUP,
    WNDCLASSEXW, WS_POPUP,
};

use crate::error::PlatformError;
use crate::traits::{TrayAction, TrayHandle, TrayIcon};

const TRAY_ICON_ID: u32 = 1;
const WM_APP_STOP: u32 = WM_APP + 1;
const WM_APP_TRAY: u32 = WM_APP + 10;

const IDM_OPEN: usize = 1001;
const IDM_CONFIG: usize = 1002;
const IDM_EXIT: usize = 1003;

const WINDOW_CLASS_NAME: PCWSTR = w!("KasumiTrayMessageWindow");

static TRAY_ICO_BYTES: &[u8] = include_bytes!("../../../../packaging/windows/kasumi.ico");
static REGISTER_CLASS_ONCE: Once = Once::new();

/// Handle returned by [`WindowsTrayIcon::start`] that removes the tray icon
/// and terminates the message loop thread when stopped or dropped.
pub struct WindowsTrayHandle {
    hwnd: AtomicUsize,
    join_handle: Mutex<Option<JoinHandle<()>>>,
}

impl TrayHandle for WindowsTrayHandle {
    fn stop(&self) {
        let raw_hwnd = self.hwnd.swap(0, Ordering::AcqRel);
        if raw_hwnd != 0 {
            let hwnd = HWND(raw_hwnd as *mut c_void);
            if let Err(err) = unsafe { PostMessageW(hwnd, WM_APP_STOP, WPARAM(0), LPARAM(0)) } {
                tracing::debug!("PostMessageW(WM_APP_STOP) for tray failed: {err}");
            }
        }

        if let Ok(mut guard) = self.join_handle.lock() {
            if let Some(handle) = guard.take() {
                if handle.thread().id() != thread::current().id() {
                    let _ = handle.join();
                }
            }
        }
    }
}

impl Drop for WindowsTrayHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Windows system tray (notification area) integration using `Shell_NotifyIconW`
/// and a dedicated hidden top-level window with a blocking `GetMessageW` loop (0% idle CPU).
#[derive(Debug, Default)]
pub struct WindowsTrayIcon;

impl WindowsTrayIcon {
    pub fn new() -> Self {
        Self
    }
}

impl TrayIcon for WindowsTrayIcon {
    fn start(
        &self,
        tooltip: &str,
        on_action: Box<dyn Fn(TrayAction) + Send + Sync>,
    ) -> Result<Box<dyn TrayHandle>, PlatformError> {
        let tooltip_owned = tooltip.to_string();
        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<usize, PlatformError>>(1);

        let join_handle = thread::Builder::new()
            .name("kasumi-tray".to_string())
            .spawn(move || {
                run_tray_loop(&tooltip_owned, on_action, ready_tx);
            })
            .map_err(PlatformError::Io)?;

        match ready_rx.recv() {
            Ok(Ok(raw_hwnd)) => Ok(Box::new(WindowsTrayHandle {
                hwnd: AtomicUsize::new(raw_hwnd),
                join_handle: Mutex::new(Some(join_handle)),
            })),
            Ok(Err(err)) => {
                let _ = join_handle.join();
                Err(err)
            }
            Err(_) => {
                let _ = join_handle.join();
                Err(PlatformError::Os(
                    "tray icon thread exited before initialization completed".to_string(),
                ))
            }
        }
    }
}

struct TrayWindowState {
    nid: NOTIFYICONDATAW,
    hicon: HICON,
    owns_hicon: bool,
    taskbar_created_msg: u32,
    on_action: Box<dyn Fn(TrayAction) + Send + Sync>,
}

fn run_tray_loop(
    tooltip: &str,
    on_action: Box<dyn Fn(TrayAction) + Send + Sync>,
    ready_tx: mpsc::SyncSender<Result<usize, PlatformError>>,
) {
    let hinstance = match unsafe { GetModuleHandleW(PCWSTR::null()) } {
        Ok(module) => HINSTANCE(module.0),
        Err(err) => {
            let _ = ready_tx.send(Err(PlatformError::Os(format!(
                "GetModuleHandleW failed for tray: {err}"
            ))));
            return;
        }
    };

    REGISTER_CLASS_ONCE.call_once(|| {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(tray_wnd_proc),
            hInstance: hinstance,
            lpszClassName: WINDOW_CLASS_NAME,
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassExW(&wc);
        }
    });

    let (hicon, owns_hicon) = load_tray_hicon();
    let taskbar_created_msg = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };

    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        uID: TRAY_ICON_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_APP_TRAY,
        hIcon: hicon,
        ..Default::default()
    };
    encode_tip(tooltip, &mut nid.szTip);

    let state = Box::new(TrayWindowState {
        nid,
        hicon,
        owns_hicon,
        taskbar_created_msg,
        on_action,
    });
    let state_ptr = Box::into_raw(state);

    let hwnd = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            WINDOW_CLASS_NAME,
            w!("KasumiTrayWindow"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            hinstance,
            Some(state_ptr as *const c_void),
        )
    } {
        Ok(hwnd) => hwnd,
        Err(err) => {
            let recovered = unsafe { Box::from_raw(state_ptr) };
            if recovered.owns_hicon && !recovered.hicon.is_invalid() {
                unsafe {
                    let _ = DestroyIcon(recovered.hicon);
                }
            }
            let _ = ready_tx.send(Err(PlatformError::Os(format!(
                "CreateWindowExW for tray failed: {err}"
            ))));
            return;
        }
    };

    unsafe {
        (*state_ptr).nid.hWnd = hwnd;
        if !Shell_NotifyIconW(NIM_ADD, &(*state_ptr).nid).as_bool() {
            tracing::warn!("Shell_NotifyIconW(NIM_ADD) returned false on initial registration");
        }
    }

    let _ = ready_tx.send(Ok(hwnd.0 as usize));

    let mut msg = MSG::default();
    loop {
        let status = unsafe { GetMessageW(&mut msg, None, 0, 0) }.0;
        if status <= 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

unsafe extern "system" fn tray_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let createstruct = &*(lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, createstruct.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayWindowState;
    if state_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &mut *state_ptr;

    if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
        if !Shell_NotifyIconW(NIM_ADD, &state.nid).as_bool() {
            tracing::warn!("Shell_NotifyIconW(NIM_ADD) failed after TaskbarCreated");
        }
        return LRESULT(0);
    }

    match msg {
        WM_APP_TRAY => {
            let event = (lparam.0 as u32) & 0xFFFF;
            match event {
                WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                    (state.on_action)(TrayAction::OpenLauncher);
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    show_context_menu(hwnd, &*state.on_action);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_APP_STOP => {
            let _ = Shell_NotifyIconW(NIM_DELETE, &state.nid);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let recovered = Box::from_raw(state_ptr);
            let _ = Shell_NotifyIconW(NIM_DELETE, &recovered.nid);
            if recovered.owns_hicon && !recovered.hicon.is_invalid() {
                let _ = DestroyIcon(recovered.hicon);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn show_context_menu(hwnd: HWND, on_action: &(dyn Fn(TrayAction) + Send + Sync)) {
    let mut pt = POINT::default();
    if GetCursorPos(&mut pt).is_err() {
        return;
    }

    let Ok(hmenu) = CreatePopupMenu() else {
        return;
    };

    let _ = AppendMenuW(hmenu, MF_STRING, IDM_OPEN, w!("Kasumi を開く"));
    let _ = AppendMenuW(
        hmenu,
        MF_STRING,
        IDM_CONFIG,
        w!("設定ファイルを開く (config.toml)"),
    );
    let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(hmenu, MF_STRING, IDM_EXIT, w!("終了"));

    let _ = SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        hmenu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN | TPM_LEFTALIGN | TPM_NONOTIFY,
        pt.x,
        pt.y,
        0,
        hwnd,
        None,
    );
    let _ = DestroyMenu(hmenu);
    let _ = PostMessageW(hwnd, WM_NULL, WPARAM(0), LPARAM(0));

    match cmd.0 as usize {
        IDM_OPEN => on_action(TrayAction::OpenLauncher),
        IDM_CONFIG => on_action(TrayAction::OpenConfig),
        IDM_EXIT => on_action(TrayAction::Exit),
        _ => {}
    }
}

fn encode_tip(tooltip: &str, dest: &mut [u16; 128]) {
    let mut i = 0usize;
    for unit in tooltip.encode_utf16() {
        if i + 1 >= dest.len() {
            break;
        }
        dest[i] = unit;
        i += 1;
    }
    dest[i] = 0;
}

fn load_tray_hicon() -> (HICON, bool) {
    let cx = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
    let cy = unsafe { GetSystemMetrics(SM_CYSMICON) }.max(16);

    if let Some(payload) = select_ico_payload(TRAY_ICO_BYTES, cx as u32) {
        if let Ok(hicon) = unsafe {
            CreateIconFromResourceEx(payload, true, 0x0003_0000, cx, cy, IMAGE_FLAGS(0))
        } {
            if !hicon.is_invalid() {
                return (hicon, true);
            }
        }
    }

    tracing::warn!("failed to create tray icon from embedded ICO; falling back to default icon");
    match unsafe { LoadIconW(None, IDI_APPLICATION) } {
        Ok(hicon) => (hicon, false),
        Err(_) => (HICON::default(), false),
    }
}

fn select_ico_payload(ico: &[u8], desired_size: u32) -> Option<&[u8]> {
    if ico.len() < 6 {
        return None;
    }
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    if count == 0 || ico.len() < 6 + count * 16 {
        return None;
    }

    let mut best_ge: Option<(u32, usize, usize)> = None;
    let mut best_any: Option<(u32, usize, usize)> = None;

    for idx in 0..count {
        let base = 6 + idx * 16;
        let w_raw = ico[base];
        let width = if w_raw == 0 { 256 } else { w_raw as u32 };
        let bytes_in_res = u32::from_le_bytes([
            ico[base + 8],
            ico[base + 9],
            ico[base + 10],
            ico[base + 11],
        ]) as usize;
        let offset = u32::from_le_bytes([
            ico[base + 12],
            ico[base + 13],
            ico[base + 14],
            ico[base + 15],
        ]) as usize;

        if offset.checked_add(bytes_in_res).is_none_or(|end| end > ico.len()) {
            continue;
        }

        if width >= desired_size
            && best_ge.is_none_or(|(best_w, _, _)| width < best_w)
        {
            best_ge = Some((width, offset, bytes_in_res));
        }

        if best_any.is_none_or(|(best_w, _, _)| width > best_w) {
            best_any = Some((width, offset, bytes_in_res));
        }
    }

    let (_, offset, len) = best_ge.or(best_any)?;
    Some(&ico[offset..offset + len])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_ico_selects_valid_payloads() {
        let p16 = select_ico_payload(TRAY_ICO_BYTES, 16).expect("should select >=16px payload");
        assert!(!p16.is_empty());
        let p32 = select_ico_payload(TRAY_ICO_BYTES, 32).expect("should select >=32px payload");
        assert!(!p32.is_empty());
        let p256 = select_ico_payload(TRAY_ICO_BYTES, 256).expect("should select 256px payload");
        assert!(!p256.is_empty());
    }

    #[test]
    fn encode_tip_null_terminates_and_truncates() {
        let mut buf = [0u16; 128];
        encode_tip("Kasumi (Alt+Space)", &mut buf);
        assert_eq!(buf[18], 0);

        let long = "あ".repeat(200);
        encode_tip(&long, &mut buf);
        assert_eq!(buf[127], 0);
    }
}
