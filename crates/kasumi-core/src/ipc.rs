use std::fmt::Write as _;

use serde::{de::DeserializeOwned, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::error::CoreError;
use crate::model::{ExecuteOutcome, MonitorPolicy, SearchItem, ThemePreference};

/// Maximum allowed IPC payload size (256 KiB) to prevent memory spikes on malformed frames.
pub const MAX_FRAME_SIZE: usize = 256 * 1024;

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum UiToDaemon {
    RegisterUi,
    TriggerShow,
    TriggerToggle,
    Search { seq: u64, query: String },
    Execute {
        item_id: String,
        action_id: String,
        query: String,
    },
    WindowHidden,
    ShutdownNotice,
    Ping,
    ReloadConfig,
    GetDaemonStatus,
    RebuildIndex,
    OpenSettings,
}

#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum DaemonToUi {
    Show,
    Refocus,
    Hide,
    Quit,
    SearchResults { seq: u64, items: Vec<SearchItem> },
    ExecuteResult { outcome: ExecuteOutcome },
    ExecuteError { message: String },
    ConfigUpdated {
        ui_idle_timeout_secs: u64,
        reset_ime_on_show: bool,
        monitor_policy: MonitorPolicy,
        #[serde(default)]
        theme: ThemePreference,
        #[serde(default)]
        ui_trim_after_secs: u64,
    },
    Pong,
    ConfigReloadResult {
        ok: bool,
        hotkey_label: String,
        hotkey_conflict: bool,
        autostart_synced: bool,
        rescan_triggered: bool,
        error: Option<String>,
    },
    DaemonStatus {
        hotkey_label: String,
        hotkey_conflict: bool,
        autostart_enabled: bool,
        is_scanning: bool,
    },
}

/// Derives a deterministic, collision-resistant per-user token safe for Windows
/// Named Pipes, Win32 Named Mutexes, and Unix socket filenames.
pub fn user_instance_token_from(raw_user: &str) -> String {
    let trimmed = raw_user.trim();
    if !trimmed.is_empty()
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return trimmed.to_string();
    }

    let ascii_prefix: String = trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(16)
        .collect();
    let digest = Sha256::digest(raw_user.as_bytes());
    let mut hex = String::with_capacity(8);
    for &b in &digest[..4] {
        let _ = write!(&mut hex, "{b:02x}");
    }
    if ascii_prefix.is_empty() {
        format!("u_{hex}")
    } else {
        format!("{ascii_prefix}_{hex}")
    }
}

/// Returns the current OS user's safe instance token.
pub fn user_instance_token() -> String {
    let raw_user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "default".to_string());
    user_instance_token_from(&raw_user)
}

/// Returns the per-user single-instance daemon mutex name (`kasumi-daemon-<token>`).
pub fn daemon_mutex_name() -> String {
    format!("kasumi-daemon-{}", user_instance_token())
}

/// Returns the per-user single-instance settings window mutex name (`kasumi-settings-<token>`).
pub fn settings_mutex_name() -> String {
    format!("kasumi-settings-{}", user_instance_token())
}

/// Returns the platform-specific IPC endpoint name/path.
/// - Windows: `\\.\pipe\kasumi-ipc-<token>`
/// - Unix/macOS: `<temp_dir>/kasumi-<token>.sock`
pub fn ipc_endpoint() -> String {
    let token = user_instance_token();

    #[cfg(windows)]
    {
        format!(r"\\.\pipe\kasumi-ipc-{}", token)
    }

    #[cfg(not(windows))]
    {
        let mut path = std::env::temp_dir();
        path.push(format!("kasumi-{}.sock", token));
        path.to_string_lossy().into_owned()
    }
}

/// Encodes a message into a 4-byte big-endian length-prefixed postcard frame.
pub fn encode_frame<T: Serialize>(msg: &T) -> Result<Vec<u8>, CoreError> {
    let payload = postcard::to_allocvec(msg)?;
    if payload.len() > MAX_FRAME_SIZE {
        return Err(CoreError::Other(format!(
            "IPC frame too large: {} bytes (max {})",
            payload.len(),
            MAX_FRAME_SIZE
        )));
    }
    let len = payload.len() as u32;
    let mut frame = Vec::with_capacity(4 + payload.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&payload);
    Ok(frame)
}

/// Decodes a postcard payload (without the 4-byte length header).
pub fn decode_frame<T: DeserializeOwned>(payload: &[u8]) -> Result<T, CoreError> {
    Ok(postcard::from_bytes(payload)?)
}

/// Writes a length-prefixed postcard frame asynchronously.
pub async fn write_frame<W, T>(writer: &mut W, msg: &T) -> Result<(), CoreError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let frame = encode_frame(msg)?;
    writer.write_all(&frame).await?;
    writer.flush().await?;
    Ok(())
}

/// Reads a length-prefixed postcard frame asynchronously.
/// Returns `Ok(None)` cleanly on EOF before the 4-byte header.
pub async fn read_frame<R, T>(reader: &mut R) -> Result<Option<T>, CoreError>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf).await {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(CoreError::Io(e)),
    }

    let len = u32::from_be_bytes(len_buf) as usize;
    if len > MAX_FRAME_SIZE {
        return Err(CoreError::Other(format!(
            "incoming IPC frame too large: {} bytes (max {})",
            len, MAX_FRAME_SIZE
        )));
    }

    let mut payload = vec![0u8; len];
    reader.read_exact(&mut payload).await?;
    let msg = decode_frame(&payload)?;
    Ok(Some(msg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Action, IconRef};
    use std::path::PathBuf;

    #[test]
    fn roundtrip_sync_frame() {
        let msg = UiToDaemon::Search {
            seq: 42,
            query: "firefox".to_string(),
        };
        let frame = encode_frame(&msg).expect("encode");
        let len = u32::from_be_bytes(frame[..4].try_into().unwrap()) as usize;
        assert_eq!(len, frame.len() - 4);
        let decoded: UiToDaemon = decode_frame(&frame[4..]).expect("decode");
        assert_eq!(decoded, msg);
    }

    #[test]
    fn user_token_disambiguates_non_ascii_usernames() {
        assert_eq!(user_instance_token_from("misty"), "misty");
        let t1 = user_instance_token_from("佐藤");
        let t2 = user_instance_token_from("鈴木");
        assert_ne!(t1, t2);
        assert!(t1.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
        assert!(t2.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    }

    #[tokio::test]
    async fn roundtrip_async_stream_and_eof() {
        let original = DaemonToUi::SearchResults {
            seq: 7,
            items: vec![SearchItem {
                id: "apps:1".to_string(),
                provider_id: "apps".to_string(),
                title: "Notepad".to_string(),
                subtitle: Some(r"C:\Windows\notepad.exe".to_string()),
                icon: Some(IconRef::CachePath(PathBuf::from("/tmp/icon.png"))),
                score: 900,
                actions: vec![Action {
                    id: "launch".to_string(),
                    label: "起動".to_string(),
                }],
            }],
        };

        let mut buf = Vec::new();
        write_frame(&mut buf, &original).await.expect("write");

        let mut cursor = std::io::Cursor::new(buf);
        let first: Option<DaemonToUi> = read_frame(&mut cursor).await.expect("read");
        assert_eq!(first, Some(original));

        let eof: Option<DaemonToUi> = read_frame(&mut cursor).await.expect("eof");
        assert_eq!(eof, None);
    }

    #[test]
    fn roundtrip_handshake_and_config_variants() {
        for msg in [
            UiToDaemon::RegisterUi,
            UiToDaemon::TriggerShow,
            UiToDaemon::TriggerToggle,
            UiToDaemon::Execute {
                item_id: "apps:vscode".to_string(),
                action_id: "launch".to_string(),
                query: "vsc".to_string(),
            },
        ] {
            let f = encode_frame(&msg).unwrap();
            assert_eq!(decode_frame::<UiToDaemon>(&f[4..]).unwrap(), msg);
        }

        for dmsg in [
            DaemonToUi::Refocus,
            DaemonToUi::Quit,
            DaemonToUi::ExecuteError {
                message: "起動失敗".to_string(),
            },
            DaemonToUi::ConfigUpdated {
                ui_idle_timeout_secs: 120,
                reset_ime_on_show: true,
                monitor_policy: MonitorPolicy::ActiveWindow,
                theme: ThemePreference::System,
                ui_trim_after_secs: 60,
            },
        ] {
            let f = encode_frame(&dmsg).unwrap();
            assert_eq!(decode_frame::<DaemonToUi>(&f[4..]).unwrap(), dmsg);
        }
    }

    #[test]
    fn roundtrip_settings_and_daemon_status_variants() {
        for msg in [
            UiToDaemon::ReloadConfig,
            UiToDaemon::GetDaemonStatus,
            UiToDaemon::RebuildIndex,
            UiToDaemon::OpenSettings,
        ] {
            let f = encode_frame(&msg).unwrap();
            assert_eq!(decode_frame::<UiToDaemon>(&f[4..]).unwrap(), msg);
        }

        for dmsg in [
            DaemonToUi::ConfigReloadResult {
                ok: true,
                hotkey_label: "Ctrl+Space".to_string(),
                hotkey_conflict: false,
                autostart_synced: true,
                rescan_triggered: true,
                error: None,
            },
            DaemonToUi::ConfigReloadResult {
                ok: false,
                hotkey_label: "Alt+Space".to_string(),
                hotkey_conflict: true,
                autostart_synced: false,
                rescan_triggered: false,
                error: Some("ホットキー登録競合".to_string()),
            },
            DaemonToUi::DaemonStatus {
                hotkey_label: "Alt+Space".to_string(),
                hotkey_conflict: false,
                autostart_enabled: true,
                is_scanning: true,
            },
            DaemonToUi::ConfigUpdated {
                ui_idle_timeout_secs: 1800,
                reset_ime_on_show: false,
                monitor_policy: MonitorPolicy::Primary,
                theme: ThemePreference::Light,
                ui_trim_after_secs: 0,
            },
        ] {
            let f = encode_frame(&dmsg).unwrap();
            assert_eq!(decode_frame::<DaemonToUi>(&f[4..]).unwrap(), dmsg);
        }

        let mutex = settings_mutex_name();
        assert_eq!(mutex, format!("kasumi-settings-{}", user_instance_token()));
    }
}
