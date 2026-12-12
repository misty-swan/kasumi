use std::ffi::c_void;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Mutex, Once};
use std::thread::{self, JoinHandle};

use windows::core::{w, HRESULT, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
    MOD_SHIFT, MOD_WIN, VK_BACK, VK_CONVERT, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1,
    VK_HOME, VK_INSERT, VK_KANA, VK_LEFT, VK_NEXT, VK_NONCONVERT, VK_OEM_1, VK_OEM_2, VK_OEM_3,
    VK_OEM_4, VK_OEM_5, VK_OEM_6, VK_OEM_7, VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD,
    VK_OEM_PLUS, VK_PAUSE, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SNAPSHOT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, PostMessageW,
    RegisterClassExW, TranslateMessage, HWND_MESSAGE, MSG, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP,
    WM_HOTKEY, WNDCLASSEXW,
};

use crate::error::PlatformError;
use crate::traits::{HotkeyHandle, HotkeyListener, HotkeySpec};

const HOTKEY_ID: i32 = 1;
const WM_APP_STOP: u32 = WM_APP + 1;
const WINDOW_CLASS_NAME: PCWSTR = w!("KasumiHotkeyMessageWindow");

static REGISTER_CLASS_ONCE: Once = Once::new();

/// Handle returned by [`WindowsHotkeyListener::listen`] that unregisters the hotkey
/// and terminates the message loop thread when stopped or dropped.
pub struct WindowsHotkeyHandle {
    hwnd: AtomicUsize,
    join_handle: Mutex<Option<JoinHandle<()>>>,
}

impl HotkeyHandle for WindowsHotkeyHandle {
    fn stop(&self) {
        let raw_hwnd = self.hwnd.swap(0, Ordering::AcqRel);
        if raw_hwnd != 0 {
            let hwnd = HWND(raw_hwnd as *mut c_void);
            if let Err(err) = unsafe { PostMessageW(hwnd, WM_APP_STOP, WPARAM(0), LPARAM(0)) } {
                tracing::debug!("PostMessageW(WM_APP_STOP) failed: {err}");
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

impl Drop for WindowsHotkeyHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Windows global hotkey listener backed by a message-only window (`HWND_MESSAGE`),
/// `RegisterHotKey`, and a blocking `GetMessageW` loop (0% idle CPU).
#[derive(Debug, Default)]
pub struct WindowsHotkeyListener;

impl WindowsHotkeyListener {
    pub fn new() -> Self {
        Self
    }
}

impl HotkeyListener for WindowsHotkeyListener {
    fn listen(
        &self,
        hotkey: HotkeySpec,
        on_trigger: Box<dyn Fn() + Send + Sync>,
    ) -> Result<Box<dyn HotkeyHandle>, PlatformError> {
        let modifiers = spec_to_modifiers(&hotkey);
        let vk = spec_to_vk(&hotkey.key)?;

        let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<usize, PlatformError>>(1);

        let join_handle = thread::Builder::new()
            .name("kasumi-hotkey".to_string())
            .spawn(move || {
                run_hotkey_loop(modifiers, vk, on_trigger, ready_tx);
            })
            .map_err(PlatformError::Io)?;

        match ready_rx.recv() {
            Ok(Ok(raw_hwnd)) => Ok(Box::new(WindowsHotkeyHandle {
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
                    "hotkey listener thread exited before initialization completed".to_string(),
                ))
            }
        }
    }
}

fn run_hotkey_loop(
    modifiers: HOT_KEY_MODIFIERS,
    vk: u32,
    on_trigger: Box<dyn Fn() + Send + Sync>,
    ready_tx: mpsc::SyncSender<Result<usize, PlatformError>>,
) {
    let hinstance = match unsafe { GetModuleHandleW(PCWSTR::null()) } {
        Ok(module) => HINSTANCE(module.0),
        Err(err) => {
            let _ = ready_tx.send(Err(PlatformError::Os(format!(
                "GetModuleHandleW failed: {err}"
            ))));
            return;
        }
    };

    REGISTER_CLASS_ONCE.call_once(|| {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(hotkey_wnd_proc),
            hInstance: hinstance,
            lpszClassName: WINDOW_CLASS_NAME,
            ..Default::default()
        };
        unsafe {
            let _ = RegisterClassExW(&wc);
        }
    });

    let hwnd = match unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            WINDOW_CLASS_NAME,
            w!(""),
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            hinstance,
            None,
        )
    } {
        Ok(hwnd) => hwnd,
        Err(err) => {
            let _ = ready_tx.send(Err(PlatformError::Os(format!(
                "CreateWindowExW(HWND_MESSAGE) failed: {err}"
            ))));
            return;
        }
    };

    if let Err(err) = unsafe { RegisterHotKey(hwnd, HOTKEY_ID, modifiers, vk) } {
        unsafe {
            let _ = DestroyWindow(hwnd);
        }
        let platform_err = if err.code() == HRESULT::from_win32(1409) {
            PlatformError::HotkeyConflict(format!("{err}"))
        } else {
            PlatformError::Os(format!("RegisterHotKey failed: {err}"))
        };
        let _ = ready_tx.send(Err(platform_err));
        return;
    }

    if ready_tx.send(Ok(hwnd.0 as usize)).is_err() {
        unsafe {
            let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
            let _ = DestroyWindow(hwnd);
        }
        return;
    }

    let mut msg = MSG::default();
    loop {
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if ret.0 <= 0 {
            if ret.0 == -1 {
                tracing::warn!("GetMessageW returned -1 in hotkey loop");
            }
            break;
        }

        if msg.message == WM_APP_STOP {
            break;
        }

        if msg.message == WM_HOTKEY && msg.wParam.0 as i32 == HOTKEY_ID {
            on_trigger();
            continue;
        }

        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    unsafe {
        let _ = UnregisterHotKey(hwnd, HOTKEY_ID);
        let _ = DestroyWindow(hwnd);
    }
}

unsafe extern "system" fn hotkey_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

fn spec_to_modifiers(spec: &HotkeySpec) -> HOT_KEY_MODIFIERS {
    let mut modifiers = MOD_NOREPEAT;
    if spec.alt {
        modifiers |= MOD_ALT;
    }
    if spec.ctrl {
        modifiers |= MOD_CONTROL;
    }
    if spec.shift {
        modifiers |= MOD_SHIFT;
    }
    if spec.win {
        modifiers |= MOD_WIN;
    }
    modifiers
}

fn spec_to_vk(key: &str) -> Result<u32, PlatformError> {
    if key.len() == 1 {
        let b = key.as_bytes()[0];
        if b.is_ascii_graphic() && !b.is_ascii_alphanumeric() {
            unsafe {
                let layout = windows::Win32::UI::Input::KeyboardAndMouse::GetKeyboardLayout(0);
                let scanned = windows::Win32::UI::Input::KeyboardAndMouse::VkKeyScanExW(b as u16, layout);
                if scanned != -1 {
                    let vk_low = (scanned as u16) & 0x00FF;
                    if vk_low != 0 && vk_low != 0xFF {
                        return Ok(vk_low as _);
                    }
                }
            }
        }
    }
    match key {
        "Space" => Ok(VK_SPACE.0 as u32),
        "Enter" => Ok(VK_RETURN.0 as u32),
        "Escape" => Ok(VK_ESCAPE.0 as u32),
        "Tab" => Ok(VK_TAB.0 as u32),
        "Backspace" => Ok(VK_BACK.0 as u32),
        "Delete" => Ok(VK_DELETE.0 as u32),
        "Insert" => Ok(VK_INSERT.0 as u32),
        "Home" => Ok(VK_HOME.0 as u32),
        "End" => Ok(VK_END.0 as u32),
        "PageUp" => Ok(VK_PRIOR.0 as u32),
        "PageDown" => Ok(VK_NEXT.0 as u32),
        "Up" => Ok(VK_UP.0 as u32),
        "Down" => Ok(VK_DOWN.0 as u32),
        "Left" => Ok(VK_LEFT.0 as u32),
        "Right" => Ok(VK_RIGHT.0 as u32),
        "Muhenkan" => Ok(VK_NONCONVERT.0 as u32),
        "Henkan" => Ok(VK_CONVERT.0 as u32),
        "Kana" => Ok(VK_KANA.0 as u32),
        "Pause" => Ok(VK_PAUSE.0 as u32),
        "PrintScreen" => Ok(VK_SNAPSHOT.0 as u32),
        ";" => Ok(VK_OEM_1.0 as u32),
        "=" | "+" | "Plus" => Ok(VK_OEM_PLUS.0 as u32),
        "," => Ok(VK_OEM_COMMA.0 as u32),
        "-" => Ok(VK_OEM_MINUS.0 as u32),
        "." => Ok(VK_OEM_PERIOD.0 as u32),
        "/" => Ok(VK_OEM_2.0 as u32),
        "`" => Ok(VK_OEM_3.0 as u32),
        "[" => Ok(VK_OEM_4.0 as u32),
        "\\" => Ok(VK_OEM_5.0 as u32),
        "]" => Ok(VK_OEM_6.0 as u32),
        "'" => Ok(VK_OEM_7.0 as u32),
        _ => {
            if key.len() == 1 {
                let b = key.as_bytes()[0].to_ascii_uppercase();
                if b.is_ascii_alphanumeric() {
                    return Ok(b as u32);
                }
            }

            if let Some(rest) = key.strip_prefix('F').or_else(|| key.strip_prefix('f')) {
                if let Ok(num) = rest.parse::<u32>() {
                    if (1..=24).contains(&num) {
                        return Ok(VK_F1.0 as u32 + (num - 1));
                    }
                }
            }

            Err(PlatformError::InvalidHotkey(format!(
                "unsupported Windows virtual key: '{key}'"
            )))
        }
    }
}
