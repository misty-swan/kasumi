use std::ffi::c_void;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::Command;

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::GetLastError;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetTimeouts,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE,
};

use crate::error::PlatformError;
use crate::traits::{old_executable_path, Updater};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const MAX_RELEASE_JSON_BYTES: usize = 1024 * 1024; // 1 MiB
const MAX_CHECKSUMS_BYTES: usize = 256 * 1024; // 256 KiB
const MAX_ASSET_BYTES: usize = 32 * 1024 * 1024; // 32 MiB

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn parse_https_url(url: &str) -> Result<(String, u16, String), PlatformError> {
    let trimmed = url.trim();
    if trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(PlatformError::Os("URL contains whitespace or control characters".into()));
    }
    let rest = trimmed
        .strip_prefix("https://")
        .ok_or_else(|| PlatformError::Os("only HTTPS URLs are permitted".into()))?;

    let (authority, path_and_query) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if authority.is_empty() || authority.contains('@') {
        return Err(PlatformError::Os(format!("invalid HTTPS URL authority: {url}")));
    }

    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) if !h.contains(']') || authority.ends_with(&format!("]:{p}")) => {
            let parsed_port = p
                .parse::<u16>()
                .map_err(|_| PlatformError::Os(format!("invalid port in URL: {url}")))?;
            (h, parsed_port)
        }
        _ => (authority, 443),
    };
    if host.is_empty() {
        return Err(PlatformError::Os(format!("empty host in URL: {url}")));
    }

    Ok((host.to_string(), port, path_and_query.to_string()))
}

/// Performs an HTTPS GET request via WinHTTP with RAII handle cleanup, HTTP 200
/// verification, and a strict `max_bytes` response size limit.
pub fn https_get_bytes(url: &str, user_agent: &str, max_bytes: usize) -> Result<Vec<u8>, PlatformError> {
    https_get_bytes_with_headers(url, user_agent, None, max_bytes)
}

fn https_get_bytes_with_headers(
    url: &str,
    user_agent: &str,
    extra_headers: Option<&str>,
    max_bytes: usize,
) -> Result<Vec<u8>, PlatformError> {
    let (host, port, path_and_query) = parse_https_url(url)?;

    let agent_wide = to_wide_null(user_agent);
    let raw_session = unsafe {
        WinHttpOpen(
            PCWSTR(agent_wide.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        )
    };
    if raw_session.is_null() {
        let err = unsafe { GetLastError() };
        return Err(PlatformError::Os(format!("WinHttpOpen failed: {err:?}")));
    }
    let session = WinHttpHandle(raw_session);

    unsafe {
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 30_000)
            .map_err(|e| PlatformError::Os(format!("WinHttpSetTimeouts failed: {e}")))?;
    }

    let host_wide = to_wide_null(&host);
    let raw_connect =
        unsafe { WinHttpConnect(session.0, PCWSTR(host_wide.as_ptr()), port, 0) };
    if raw_connect.is_null() {
        let err = unsafe { GetLastError() };
        return Err(PlatformError::Os(format!("WinHttpConnect failed: {err:?}")));
    }
    let connect = WinHttpHandle(raw_connect);

    let path_wide = to_wide_null(&path_and_query);
    let raw_request = unsafe {
        WinHttpOpenRequest(
            connect.0,
            w!("GET"),
            PCWSTR(path_wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        )
    };
    if raw_request.is_null() {
        let err = unsafe { GetLastError() };
        return Err(PlatformError::Os(format!(
            "WinHttpOpenRequest failed: {err:?}"
        )));
    }
    let request = WinHttpHandle(raw_request);

    let headers_wide: Option<Vec<u16>> = extra_headers.map(|h| h.encode_utf16().collect());
    unsafe {
        WinHttpSendRequest(
            request.0,
            headers_wide.as_deref(),
            None,
            0,
            0,
            0,
        )
        .map_err(|e| PlatformError::Os(format!("WinHttpSendRequest failed: {e}")))?;

        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|e| PlatformError::Os(format!("WinHttpReceiveResponse failed: {e}")))?;
    }

    let mut status_code: u32 = 0;
    let mut status_len: u32 = std::mem::size_of::<u32>() as u32;
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut c_void),
            &mut status_len,
            std::ptr::null_mut(),
        )
        .map_err(|e| PlatformError::Os(format!("WinHttpQueryHeaders failed: {e}")))?;
    }
    if status_code != 200 {
        return Err(PlatformError::Os(format!(
            "unexpected HTTP status {status_code} from {url}"
        )));
    }

    let mut out = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let mut bytes_read: u32 = 0;
        unsafe {
            WinHttpReadData(
                request.0,
                buf.as_mut_ptr() as *mut c_void,
                buf.len() as u32,
                &mut bytes_read,
            )
            .map_err(|e| PlatformError::Os(format!("WinHttpReadData failed: {e}")))?;
        }
        if bytes_read == 0 {
            break;
        }
        let n = bytes_read as usize;
        if out.len().saturating_add(n) > max_bytes {
            return Err(PlatformError::Os(format!(
                "response from {url} exceeded maximum size limit ({max_bytes} bytes)"
            )));
        }
        out.extend_from_slice(&buf[..n]);
    }

    Ok(out)
}





/// Windows implementation of [`Updater`] backed by native WinHTTP and SHA-256 verification.
#[derive(Debug, Default)]
pub struct WindowsUpdater;

impl WindowsUpdater {
    pub fn new() -> Self {
        Self
    }
}

impl Updater for WindowsUpdater {
    fn fetch_latest_release(
        &self,
        current_version: &str,
    ) -> Result<kasumi_core::ReleaseInfo, PlatformError> {
        let ver = current_version.trim();
        let ua_ver = if ver.is_empty() {
            env!("CARGO_PKG_VERSION")
        } else {
            ver
        };
        let user_agent = format!("Kasumi/{ua_ver}");
        let bytes = https_get_bytes_with_headers(
            kasumi_core::GITHUB_LATEST_RELEASE_API_URL,
            &user_agent,
            Some("Accept: application/vnd.github+json\r\n"),
            MAX_RELEASE_JSON_BYTES,
        )?;
        let json_text = std::str::from_utf8(&bytes).map_err(|e| {
            PlatformError::Os(format!("GitHub release response is not valid UTF-8: {e}"))
        })?;
        kasumi_core::parse_github_latest_release_json(json_text)
            .map_err(|e| PlatformError::Os(format!("invalid GitHub release metadata: {e}")))
    }

    fn download_and_spawn_update(
        &self,
        release: &kasumi_core::ReleaseInfo,
        current_exe: &Path,
    ) -> Result<(), PlatformError> {
        let user_agent = format!("Kasumi/{}", env!("CARGO_PKG_VERSION"));
        let install_dir = current_exe.parent().ok_or_else(|| {
            crate::error::PlatformError::Os(
                "実行ファイルの親ディレクトリを取得できませんでした".to_string(),
            )
        })?;

        let checksums_url = release.checksums_url.as_deref().ok_or_else(|| {
            crate::error::PlatformError::Os(
                "リリースに SHA256SUMS.txt が含まれていません".to_string(),
            )
        })?;
        let checksums_bytes = https_get_bytes(checksums_url, &user_agent, MAX_CHECKSUMS_BYTES)?;
        let checksums_text = String::from_utf8(checksums_bytes).map_err(|e| {
            crate::error::PlatformError::Os(format!("SHA256SUMS.txt の UTF-8 解析に失敗: {e}"))
        })?;

        let clean_ver: String = release
            .version
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(*c, '.' | '-' | '_'))
            .take(32)
            .collect();
        let work_dir = kasumi_core::updates_dir().join(format!(
            "{}-{}",
            if clean_ver.is_empty() { "latest" } else { &clean_ver },
            std::process::id()
        ));

        let is_installer = install_dir.join("unins000.exe").is_file();
        if is_installer {
            let installer_url = release.installer_url.as_deref().ok_or_else(|| {
                crate::error::PlatformError::Os(
                    "リリースにインストーラー (kasumi-setup-x86_64.exe) が含まれていません"
                        .to_string(),
                )
            })?;
            let expected_hash = kasumi_core::parse_sha256sums(
                &checksums_text,
                kasumi_core::INSTALLER_ASSET_NAME,
            )
            .ok_or_else(|| {
                crate::error::PlatformError::Os(
                    "SHA256SUMS.txt にインストーラーのハッシュが見つかりません".to_string(),
                )
            })?;

            // Verify SHA-256 in memory BEFORE creating directories or writing bytes to disk.
            let installer_bytes = https_get_bytes(installer_url, &user_agent, MAX_ASSET_BYTES)?;
            if !kasumi_core::verify_sha256(&installer_bytes, &expected_hash) {
                return Err(crate::error::PlatformError::Os(
                    "インストーラーの SHA-256 ハッシュ検証に失敗しました（ファイルは書き出されていません）"
                        .to_string(),
                ));
            }

            if work_dir.exists() {
                let _ = fs::remove_dir_all(&work_dir);
            }
            fs::create_dir_all(&work_dir)?;
            let installer_path = work_dir.join(kasumi_core::INSTALLER_ASSET_NAME);
            fs::write(&installer_path, &installer_bytes)?;

            Command::new(&installer_path)
                .args([
                    "/VERYSILENT",
                    "/SUPPRESSMSGBOXES",
                    "/NORESTART",
                    "/CLOSEAPPLICATIONS",
                ])
                .current_dir(install_dir)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()?;
            Ok(())
        } else {
            let zip_url = release.portable_zip_url.as_deref().ok_or_else(|| {
                crate::error::PlatformError::Os(
                    "リリースにポータブル版 ZIP が含まれていません".to_string(),
                )
            })?;
            let expected_hash = kasumi_core::parse_sha256sums(
                &checksums_text,
                kasumi_core::PORTABLE_ZIP_ASSET_NAME,
            )
            .ok_or_else(|| {
                crate::error::PlatformError::Os(
                    "SHA256SUMS.txt にポータブル版 ZIP のハッシュが見つかりません".to_string(),
                )
            })?;

            // Verify SHA-256 in memory BEFORE touching disk.
            let zip_bytes = https_get_bytes(zip_url, &user_agent, MAX_ASSET_BYTES)?;
            if !kasumi_core::verify_sha256(&zip_bytes, &expected_hash) {
                return Err(crate::error::PlatformError::Os(
                    "ポータブル版 ZIP の SHA-256 ハッシュ検証に失敗しました（ファイルは書き出されていません）"
                        .to_string(),
                ));
            }

            if work_dir.exists() {
                let _ = fs::remove_dir_all(&work_dir);
            }
            let extract_dir = work_dir.join("extracted");
            fs::create_dir_all(&extract_dir)?;
            let zip_path = work_dir.join(kasumi_core::PORTABLE_ZIP_ASSET_NAME);
            fs::write(&zip_path, &zip_bytes)?;

            let system_root =
                std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string());
            let tar_exe = std::path::PathBuf::from(system_root)
                .join("System32")
                .join("tar.exe");
            let status = Command::new(&tar_exe)
                .arg("-xf")
                .arg(&zip_path)
                .arg("-C")
                .arg(&extract_dir)
                .creation_flags(CREATE_NO_WINDOW)
                .status()?;
            if !status.success() {
                let _ = fs::remove_dir_all(&work_dir);
                return Err(crate::error::PlatformError::Os(format!(
                    "tar.exe による更新アーカイブの展開に失敗しました (status: {status})"
                )));
            }

            let extracted_exe = extract_dir.join("kasumi.exe");
            if !extracted_exe.is_file() {
                let _ = fs::remove_dir_all(&work_dir);
                return Err(crate::error::PlatformError::Os(
                    "展開されたアーカイブ内に kasumi.exe が見つかりません".to_string(),
                ));
            }

            let old_exe = old_executable_path(current_exe);
            if old_exe.exists() {
                let _ = fs::remove_file(&old_exe);
            }

            fs::rename(current_exe, &old_exe)?;
            if let Err(copy_err) = fs::copy(&extracted_exe, current_exe) {
                let _ = fs::rename(&old_exe, current_exe);
                let _ = fs::remove_dir_all(&work_dir);
                return Err(crate::error::PlatformError::Io(copy_err));
            }
            let _ = fs::remove_dir_all(&work_dir);

            let pid_str = std::process::id().to_string();
            if let Err(spawn_err) = Command::new(current_exe)
                .args(["--daemon", "--wait-pid", &pid_str])
                .current_dir(install_dir)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
            {
                let _ = fs::remove_file(current_exe);
                let _ = fs::rename(&old_exe, current_exe);
                return Err(crate::error::PlatformError::Io(spawn_err));
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_https_url_enforces_https_and_extracts_parts() {
        let (h, p, pq) =
            parse_https_url("https://api.github.com/repos/misty-swan/kasumi/releases/latest")
                .unwrap();
        assert_eq!(h, "api.github.com");
        assert_eq!(p, 443);
        assert_eq!(pq, "/repos/misty-swan/kasumi/releases/latest");

        let (h2, p2, pq2) = parse_https_url("https://example.com:8443").unwrap();
        assert_eq!(h2, "example.com");
        assert_eq!(p2, 8443);
        assert_eq!(pq2, "/");

        assert!(parse_https_url("http://api.github.com/foo").is_err());
        assert!(parse_https_url("https://user@api.github.com/foo").is_err());
        assert!(parse_https_url("https:///foo").is_err());
    }
}
