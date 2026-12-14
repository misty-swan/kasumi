use std::ffi::{c_void, OsStr};
use std::io;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, ERROR_LOCK_VIOLATION,
    ERROR_SHARING_VIOLATION, HANDLE, INVALID_HANDLE_VALUE,
};
use windows::Win32::Security::{
    AddAccessAllowedAce, GetLengthSid, GetTokenInformation, InitializeAcl,
    InitializeSecurityDescriptor, SetSecurityDescriptorDacl, TokenUser, ACL, ACL_REVISION,
    PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, SECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::{
    MoveFileExW, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
    MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::LibraryLoader::{
    SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::System::Pipes::{
    CreateNamedPipeW, NAMED_PIPE_MODE, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::ProcessStatus::EmptyWorkingSet;
use windows::Win32::System::Threading::{
    CreateMutexW, GetCurrentProcess, OpenProcess, OpenProcessToken, SetProcessWorkingSetSize,
    WaitForSingleObject, PROCESS_SYNCHRONIZE,
};

use crate::error::PlatformError;

const SECURITY_DESCRIPTOR_REVISION_1: u32 = 1u32;
const GENERIC_ALL_MASK: u32 = 0x1000_0000u32;
const ACCESS_ALLOWED_ACE_HEADER_BYTES: usize = 12;

/// Attaches stdout/stderr to the parent console when launched from an existing terminal
/// despite the Windows GUI subsystem (`windows_subsystem = "windows"`).
pub fn attach_parent_console() {
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

/// Hardens dynamic library search order so dynamic `LoadLibrary` calls only search
/// `%SystemRoot%\System32`, mitigating working-directory and application-directory DLL hijacking.
pub fn harden_process_security() {
    unsafe {
        let _ = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32);
    }
}

/// Trims the current process working set to release unused physical RAM back to Windows.
///
/// Calls `EmptyWorkingSet(GetCurrentProcess())` first and falls back to
/// `SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX)` on failure.
pub fn trim_working_set() {
    unsafe {
        let process = GetCurrentProcess();
        if EmptyWorkingSet(process).is_err() {
            let _ = SetProcessWorkingSetSize(process, usize::MAX, usize::MAX);
        }
    }
}

/// Returns `true` if a `MoveFileExW` error is a transient contention/lock error worth retrying.
fn is_transient_move_error(err: &windows::core::Error) -> bool {
    let code = err.code();
    code == ERROR_ACCESS_DENIED.to_hresult()
        || code == ERROR_SHARING_VIOLATION.to_hresult()
        || code == ERROR_LOCK_VIOLATION.to_hresult()
}

/// Atomically replaces `dst` with `src` using `MoveFileExW` with write-through and up to 3 retries
/// on transient lock/sharing errors (`ERROR_ACCESS_DENIED`, `ERROR_SHARING_VIOLATION`,
/// `ERROR_LOCK_VIOLATION`).
///
/// On failure after all retries, removes `src` as best-effort cleanup before returning the error.
pub fn replace_file_atomic(src: &Path, dst: &Path) -> Result<(), PlatformError> {
    let src_wide = match encode_wide_path(src) {
        Ok(w) => w,
        Err(err) => {
            let _ = std::fs::remove_file(src);
            return Err(err.into());
        }
    };
    let dst_wide = match encode_wide_path(dst) {
        Ok(w) => w,
        Err(err) => {
            let _ = std::fs::remove_file(src);
            return Err(err.into());
        }
    };

    let flags = MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH;
    let mut last_err = None;

    for attempt in 0..3 {
        let res = unsafe {
            MoveFileExW(
                PCWSTR(src_wide.as_ptr()),
                PCWSTR(dst_wide.as_ptr()),
                flags,
            )
        };
        match res {
            Ok(()) => return Ok(()),
            Err(err) => {
                let retryable = is_transient_move_error(&err);
                last_err = Some(err);
                if retryable && attempt < 2 {
                    std::thread::sleep(Duration::from_millis(25));
                } else {
                    break;
                }
            }
        }
    }

    let _ = std::fs::remove_file(src);
    let err = last_err
        .map(win32_error_to_io)
        .unwrap_or_else(|| io::Error::new(io::ErrorKind::Other, "MoveFileExW failed"));
    Err(err.into())
}

/// Waits up to `timeout_ms` milliseconds for the target process `pid` to terminate.
/// Returns quietly if the process has already exited or cannot be opened.
pub fn wait_for_process_exit(pid: u32, timeout_ms: u32) {
    if pid == 0 {
        return;
    }
    unsafe {
        if let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            if !handle.is_invalid() {
                let _ = WaitForSingleObject(handle, timeout_ms);
                let _ = CloseHandle(handle);
            }
        }
    }
}

/// RAII guard holding the OS named mutex that enforces single-instance daemon execution.
#[derive(Debug)]
pub struct SingleInstanceGuard {
    _handle: OwnedHandle,
}

/// Attempts to create and hold a session-local named Win32 mutex (`Local\<sanitized>`).
/// Returns `Ok(Some(guard))` if this process is the primary instance, or `Ok(None)` if another
/// instance already holds the mutex.
pub fn try_acquire_single_instance(name: &str) -> Result<Option<SingleInstanceGuard>, PlatformError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(PlatformError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "mutex name must not be empty",
        )));
    }
    let mutex_name = if let Some(rest) = trimmed.strip_prefix("Local\\") {
        format!("Local\\{}", rest.replace('\\', "_"))
    } else if let Some(rest) = trimmed.strip_prefix("Global\\") {
        format!("Global\\{}", rest.replace('\\', "_"))
    } else {
        format!("Local\\{}", trimmed.replace('\\', "_"))
    };
    let wide_name = encode_wide_nul(&mutex_name)?;

    unsafe {
        match CreateMutexW(None, false, PCWSTR(wide_name.as_ptr())) {
            Ok(handle) => {
                let last_err = GetLastError();
                if last_err == ERROR_ALREADY_EXISTS {
                    let _ = CloseHandle(handle);
                    return Ok(None);
                }
                if handle.is_invalid() {
                    return Err(io::Error::last_os_error().into());
                }
                let owned = OwnedHandle::from_raw_handle(handle.0 as RawHandle);
                Ok(Some(SingleInstanceGuard { _handle: owned }))
            }
            Err(err) => {
                if err.code() == ERROR_ACCESS_DENIED.to_hresult() {
                    return Ok(None);
                }
                Err(win32_error_to_io(err).into())
            }
        }
    }
}

/// Creates a Win32 named pipe instance restricted by DACL exclusively to the current process owner's
/// `TokenUser` SID (`GENERIC_ALL`), rejecting remote SMB/network clients and using overlapped duplex byte mode.
pub fn create_restricted_named_pipe_raw(
    endpoint: &str,
    first_instance: bool,
) -> io::Result<OwnedHandle> {
    let wide_endpoint = encode_wide_nul(endpoint)?;

    unsafe {
        let mut token_raw = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token_raw)
            .map_err(win32_error_to_io)?;
        let _token_guard = HandleCloseGuard(token_raw);

        let mut token_info_len = 0u32;
        let _ = GetTokenInformation(token_raw, TokenUser, None, 0, &mut token_info_len);
        if token_info_len == 0 {
            return Err(io::Error::last_os_error());
        }

        let mut token_user_buf = vec![0u64; (token_info_len as usize + 7) / 8];
        GetTokenInformation(
            token_raw,
            TokenUser,
            Some(token_user_buf.as_mut_ptr().cast::<c_void>()),
            token_info_len,
            &mut token_info_len,
        )
        .map_err(win32_error_to_io)?;

        let token_user = &*(token_user_buf.as_ptr().cast::<TOKEN_USER>());
        let user_sid = token_user.User.Sid;
        if user_sid.0.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "process TokenUser returned a null SID",
            ));
        }

        let sid_len = GetLengthSid(user_sid);
        if sid_len == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "GetLengthSid returned 0 for current TokenUser SID",
            ));
        }

        let acl_bytes = (size_of::<ACL>()
            + ACCESS_ALLOWED_ACE_HEADER_BYTES
            - size_of::<u32>()
            + sid_len as usize
            + 7)
            & !7;
        let mut acl_buf = vec![0u64; acl_bytes / 8];
        let acl_ptr = acl_buf.as_mut_ptr().cast::<ACL>();

        InitializeAcl(acl_ptr, acl_bytes as u32, ACL_REVISION).map_err(win32_error_to_io)?;
        AddAccessAllowedAce(acl_ptr, ACL_REVISION, GENERIC_ALL_MASK, user_sid)
            .map_err(win32_error_to_io)?;

        let mut sd = SECURITY_DESCRIPTOR::default();
        let p_sd = PSECURITY_DESCRIPTOR((&mut sd as *mut SECURITY_DESCRIPTOR).cast::<c_void>());
        InitializeSecurityDescriptor(p_sd, SECURITY_DESCRIPTOR_REVISION_1)
            .map_err(win32_error_to_io)?;
        SetSecurityDescriptorDacl(p_sd, true, Some(acl_ptr.cast_const()), false)
            .map_err(win32_error_to_io)?;

        let sa = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: (&mut sd as *mut SECURITY_DESCRIPTOR).cast::<c_void>(),
            bInheritHandle: false.into(),
        };

        let mut open_mode_u32 = PIPE_ACCESS_DUPLEX.0 | FILE_FLAG_OVERLAPPED.0;
        if first_instance {
            open_mode_u32 |= FILE_FLAG_FIRST_PIPE_INSTANCE.0;
        }
        let open_mode = FILE_FLAGS_AND_ATTRIBUTES(open_mode_u32);

        let pipe_mode_u32 = PIPE_TYPE_BYTE.0
            | PIPE_READMODE_BYTE.0
            | PIPE_WAIT.0
            | PIPE_REJECT_REMOTE_CLIENTS.0;
        let pipe_mode = NAMED_PIPE_MODE(pipe_mode_u32);

        let handle = CreateNamedPipeW(
            PCWSTR(wide_endpoint.as_ptr()),
            open_mode,
            pipe_mode,
            255,
            65536,
            65536,
            0,
            Some(&sa as *const SECURITY_ATTRIBUTES),
        );

        if handle == INVALID_HANDLE_VALUE || handle.is_invalid() {
            return Err(io::Error::last_os_error());
        }

        Ok(OwnedHandle::from_raw_handle(handle.0 as RawHandle))
    }
}

struct HandleCloseGuard(HANDLE);

impl Drop for HandleCloseGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

fn encode_wide_nul(s: &str) -> io::Result<Vec<u16>> {
    if s.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Win32 object name must not be empty",
        ));
    }
    let mut wide: Vec<u16> = OsStr::new(s).encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Win32 object name contains interior NUL character",
        ));
    }
    wide.push(0);
    Ok(wide)
}

fn encode_wide_path(path: &Path) -> io::Result<Vec<u16>> {
    let os = path.as_os_str();
    if os.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Win32 path must not be empty",
        ));
    }
    let mut wide: Vec<u16> = os.encode_wide().collect();
    if wide.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Win32 path contains interior NUL character",
        ));
    }
    wide.push(0);
    Ok(wide)
}

fn win32_error_to_io(err: windows::core::Error) -> io::Error {
    let hr = err.code().0 as u32;
    if (hr & 0xFFFF_0000) == 0x8007_0000 {
        io::Error::from_raw_os_error((hr & 0xFFFF) as i32)
    } else {
        io::Error::new(io::ErrorKind::Other, err.to_string())
    }
}
