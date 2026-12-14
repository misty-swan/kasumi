//! 設定ファイルの原子的保存およびデーモンとのワンショット IPC 連携。
//!
//! 重要: 本モジュールのワンショット IPC 接続では `UiToDaemon::RegisterUi` を一切送信しない。
//! 常駐ランチャー UI のセッションを妨害せず、状態取得・設定再読込・インデックス再構築のみを行う。

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use kasumi_core::{
    read_frame, render_updated_config_toml, write_frame, Config, DaemonToUi, UiToDaemon,
};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};

const IPC_TIMEOUT: Duration = Duration::from_secs(3);

/// 設定ファイル保存の結果メタデータ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveFileOutcome {
    /// 既存ファイルが構文破損しており `.bak` へ退避したか。
    pub backed_up_corrupt_file: bool,
}

/// デーモン状態取得の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DaemonStatusOutcome {
    Connected {
        hotkey_label: String,
        hotkey_conflict: bool,
        autostart_enabled: bool,
        is_scanning: bool,
    },
    DaemonNotRunning,
    Error(String),
}

/// 保存＋デーモンへの `ReloadConfig` 通知結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveAndReloadOutcome {
    pub file_saved: bool,
    pub backed_up_corrupt_file: bool,
    pub save_error: Option<String>,
    pub reload: ReloadOutcome,
}

/// `ReloadConfig` ワンショット IPC の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReloadOutcome {
    NotAttempted,
    Applied {
        ok: bool,
        hotkey_label: String,
        hotkey_conflict: bool,
        autostart_synced: bool,
        rescan_triggered: bool,
        error: Option<String>,
    },
    DaemonNotRunning,
    Error(String),
}

/// `RebuildIndex` ワンショット IPC の結果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RebuildIndexOutcome {
    Triggered,
    DaemonNotRunning,
    Error(String),
}

/// フォームから構築した `Config` を正規化し、既存コメントを保持しつつ原子的に保存する。
///
/// 既存の `config.toml` が構文破損している場合は `<path>.bak` へ退避してから再生成する。
pub fn save_config_file(path: &Path, config: &Config) -> Result<SaveFileOutcome, String> {
    let mut sanitized = config.clone();
    sanitized.sanitize();

    let existing_raw = match std::fs::read_to_string(path) {
        Ok(content) => Some(content),
        Err(err) if err.kind() == ErrorKind::NotFound => None,
        Err(err) => {
            return Err(format!(
                "既存の設定ファイル読み込みに失敗しました ({}): {err}",
                path.display()
            ));
        }
    };

    let mut backed_up_corrupt_file = false;
    let existing_for_render = match existing_raw {
        Some(raw) => {
            if is_valid_toml_document(&raw, &sanitized) {
                Some(raw)
            } else {
                let mut bak_os = path.as_os_str().to_os_string();
                bak_os.push(".bak");
                let bak_path = PathBuf::from(bak_os);
                kasumi_platform::atomic_write_file(&bak_path, raw.as_bytes()).map_err(|err| {
                    format!(
                        "破損した設定ファイルのバックアップ作成に失敗しました ({}): {err}",
                        bak_path.display()
                    )
                })?;
                backed_up_corrupt_file = true;
                None
            }
        }
        None => None,
    };

    let rendered = render_updated_config_toml(existing_for_render.as_deref(), &sanitized)
        .map_err(|err| format!("設定 TOML の生成に失敗しました: {err}"))?;

    kasumi_platform::atomic_write_file(path, rendered.as_bytes())
        .map_err(|err| format!("設定ファイルの保存に失敗しました ({}): {err}", path.display()))?;

    Ok(SaveFileOutcome {
        backed_up_corrupt_file,
    })
}

/// 取得済みの設定ファイル文字列が TOML として構文妥当かをインメモリで検証する。
fn is_valid_toml_document(raw: &str, sanitized: &Config) -> bool {
    const PROBE_MARKER: &str = "# __kasumi_toml_probe_8f3a9c__";
    let body = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let probed = format!("{PROBE_MARKER}\n{body}");
    match render_updated_config_toml(Some(&probed), sanitized) {
        Ok(rendered) => rendered.starts_with(PROBE_MARKER),
        Err(_) => false,
    }
}

/// デーモンへワンショット `GetDaemonStatus` を送信して現在の状態を取得する。
pub async fn fetch_daemon_status(endpoint: String) -> DaemonStatusOutcome {
    let stream = match connect(&endpoint).await {
        Ok(s) => s,
        Err(ConnectError::NotRunning) => return DaemonStatusOutcome::DaemonNotRunning,
        Err(ConnectError::Other(err)) => return DaemonStatusOutcome::Error(err),
    };

    match send_and_recv_oneshot(stream, UiToDaemon::GetDaemonStatus).await {
        Ok(Some(DaemonToUi::DaemonStatus {
            hotkey_label,
            hotkey_conflict,
            autostart_enabled,
            is_scanning,
        })) => DaemonStatusOutcome::Connected {
            hotkey_label,
            hotkey_conflict,
            autostart_enabled,
            is_scanning,
        },
        Ok(Some(other)) => DaemonStatusOutcome::Error(format!(
            "デーモンから予期しない応答を受信しました: {other:?}"
        )),
        Ok(None) => DaemonStatusOutcome::Error(
            "デーモンが応答を返さずに接続を閉じました".to_string(),
        ),
        Err(err) => DaemonStatusOutcome::Error(err),
    }
}

/// 設定ファイルを保存したうえで、起動中デーモンへ `ReloadConfig` をワンショット送信する。
pub async fn save_and_reload(
    path: PathBuf,
    config: Config,
    endpoint: String,
) -> SaveAndReloadOutcome {
    let save_res = tokio::task::spawn_blocking(move || save_config_file(&path, &config)).await;

    let file_outcome = match save_res {
        Ok(Ok(outcome)) => outcome,
        Ok(Err(err)) => {
            return SaveAndReloadOutcome {
                file_saved: false,
                backed_up_corrupt_file: false,
                save_error: Some(err),
                reload: ReloadOutcome::NotAttempted,
            };
        }
        Err(err) => {
            return SaveAndReloadOutcome {
                file_saved: false,
                backed_up_corrupt_file: false,
                save_error: Some(format!("保存タスクの実行に失敗しました: {err}")),
                reload: ReloadOutcome::NotAttempted,
            };
        }
    };

    let reload = match connect(&endpoint).await {
        Err(ConnectError::NotRunning) => ReloadOutcome::DaemonNotRunning,
        Err(ConnectError::Other(err)) => ReloadOutcome::Error(err),
        Ok(stream) => match send_and_recv_oneshot(stream, UiToDaemon::ReloadConfig).await {
            Ok(Some(DaemonToUi::ConfigReloadResult {
                ok,
                hotkey_label,
                hotkey_conflict,
                autostart_synced,
                rescan_triggered,
                error,
            })) => ReloadOutcome::Applied {
                ok,
                hotkey_label,
                hotkey_conflict,
                autostart_synced,
                rescan_triggered,
                error,
            },
            Ok(Some(other)) => ReloadOutcome::Error(format!(
                "デーモンから予期しない応答を受信しました: {other:?}"
            )),
            Ok(None) => ReloadOutcome::Error(
                "設定ファイルは保存されましたが、デーモンから再読込結果を取得できませんでした"
                    .to_string(),
            ),
            Err(err) => ReloadOutcome::Error(err),
        },
    };

    SaveAndReloadOutcome {
        file_saved: true,
        backed_up_corrupt_file: file_outcome.backed_up_corrupt_file,
        save_error: None,
        reload,
    }
}

/// 起動中デーモンへ `RebuildIndex` をワンショット送信し、`Pong` 応答を待機する。
pub async fn trigger_rebuild_index(endpoint: String) -> RebuildIndexOutcome {
    let stream = match connect(&endpoint).await {
        Ok(s) => s,
        Err(ConnectError::NotRunning) => return RebuildIndexOutcome::DaemonNotRunning,
        Err(ConnectError::Other(err)) => return RebuildIndexOutcome::Error(err),
    };

    match send_and_recv_oneshot(stream, UiToDaemon::RebuildIndex).await {
        Ok(Some(DaemonToUi::Pong)) => RebuildIndexOutcome::Triggered,
        Ok(Some(other)) => RebuildIndexOutcome::Error(format!(
            "デーモンから予期しない応答を受信しました: {other:?}"
        )),
        Ok(None) => RebuildIndexOutcome::Error(
            "デーモンが応答を返さずに接続を閉じました".to_string(),
        ),
        Err(err) => RebuildIndexOutcome::Error(err),
    }
}

/// 任意の非同期ストリームに対してワンショット要求を送信し、1 フレーム応答を受信する。
async fn send_and_recv_oneshot<S>(
    mut stream: S,
    request: UiToDaemon,
) -> Result<Option<DaemonToUi>, String>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    tokio::time::timeout(IPC_TIMEOUT, async {
        write_frame(&mut stream, &request)
            .await
            .map_err(|e| format!("IPC 送信エラー: {e}"))?;
        let resp = read_frame::<_, DaemonToUi>(&mut stream)
            .await
            .map_err(|e| format!("IPC 受信エラー: {e}"))?;
        let _ = stream.shutdown().await;
        Ok(resp)
    })
    .await
    .map_err(|_| "デーモンとの IPC 通信がタイムアウトしました".to_string())?
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ConnectError {
    NotRunning,
    Other(String),
}

fn classify_connect_io_error(err: std::io::Error) -> ConnectError {
    if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) {
        ConnectError::NotRunning
    } else {
        ConnectError::Other(format!("デーモンへの IPC 接続に失敗しました: {err}"))
    }
}

#[cfg(windows)]
async fn connect(
    endpoint: &str,
) -> Result<tokio::net::windows::named_pipe::NamedPipeClient, ConnectError> {
    match tokio::time::timeout(IPC_TIMEOUT, connect_inner(endpoint)).await {
        Ok(Ok(client)) => Ok(client),
        Ok(Err(err)) => Err(classify_connect_io_error(err)),
        Err(_) => Err(ConnectError::Other(
            "デーモンへの IPC 接続がタイムアウトしました".to_string(),
        )),
    }
}

#[cfg(windows)]
async fn connect_inner(
    endpoint: &str,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    use tokio::net::windows::named_pipe::ClientOptions;

    const ERROR_PIPE_BUSY: i32 = 231;
    const MAX_BUSY_RETRIES: u32 = 3;
    const BUSY_RETRY_DELAY: Duration = Duration::from_millis(50);

    let mut busy_retries = 0;
    loop {
        match ClientOptions::new().open(endpoint) {
            Ok(client) => return Ok(client),
            Err(err)
                if err.raw_os_error() == Some(ERROR_PIPE_BUSY)
                    && busy_retries < MAX_BUSY_RETRIES =>
            {
                busy_retries += 1;
                tokio::time::sleep(BUSY_RETRY_DELAY).await;
            }
            Err(err) => return Err(err),
        }
    }
}

#[cfg(unix)]
async fn connect(endpoint: &str) -> Result<tokio::net::UnixStream, ConnectError> {
    match tokio::time::timeout(IPC_TIMEOUT, tokio::net::UnixStream::connect(endpoint)).await {
        Ok(Ok(stream)) => Ok(stream),
        Ok(Err(err)) => Err(classify_connect_io_error(err)),
        Err(_) => Err(ConnectError::Other(
            "デーモンへの IPC 接続がタイムアウトしました".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kasumi_core::{MonitorPolicy, ThemePreference};

    #[test]
    fn save_config_file_preserves_comments_and_backs_up_corrupt_toml() {
        let root = std::env::temp_dir().join(format!(
            "kasumi-settings-ipc-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let cfg_path = root.join("config.toml");
        std::fs::write(
            &cfg_path,
            "# ユーザーコメント\nhotkey = \"Alt+Space\"\nmax_results = 10\n",
        )
        .unwrap();

        let mut cfg = Config::default();
        cfg.hotkey = "Ctrl+Space".to_string();
        cfg.max_results = 25;
        cfg.theme = ThemePreference::Light;
        cfg.monitor_policy = MonitorPolicy::Primary;

        let out = save_config_file(&cfg_path, &cfg).expect("save should succeed");
        assert!(!out.backed_up_corrupt_file);

        let saved_text = std::fs::read_to_string(&cfg_path).unwrap();
        assert!(saved_text.contains("# ユーザーコメント"));
        let reloaded = kasumi_core::load_config(Some(&cfg_path)).unwrap();
        assert_eq!(reloaded.hotkey, "Ctrl+Space");
        assert_eq!(reloaded.max_results, 25);
        assert_eq!(reloaded.theme, ThemePreference::Light);
        assert_eq!(reloaded.monitor_policy, MonitorPolicy::Primary);

        // 破損ファイルの .bak 退避確認
        std::fs::write(&cfg_path, "this is [invalid toml ===").unwrap();
        let out2 = save_config_file(&cfg_path, &cfg).expect("corrupt save should recover");
        assert!(out2.backed_up_corrupt_file);

        let bak_path = root.join("config.toml.bak");
        assert!(bak_path.is_file());
        assert_eq!(
            std::fs::read_to_string(&bak_path).unwrap(),
            "this is [invalid toml ==="
        );
        assert_eq!(
            kasumi_core::load_config(Some(&cfg_path)).unwrap().hotkey,
            "Ctrl+Space"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn oneshot_ipc_does_not_send_register_ui() {
        let (client, mut server) = tokio::io::duplex(4096);

        let server_task = tokio::spawn(async move {
            let req = read_frame::<_, UiToDaemon>(&mut server)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(req, UiToDaemon::ReloadConfig);
            write_frame(
                &mut server,
                &DaemonToUi::ConfigReloadResult {
                    ok: true,
                    hotkey_label: "Ctrl+Space".to_string(),
                    hotkey_conflict: false,
                    autostart_synced: true,
                    rescan_triggered: true,
                    error: None,
                },
            )
            .await
            .unwrap();
        });

        let resp = send_and_recv_oneshot(client, UiToDaemon::ReloadConfig)
            .await
            .expect("oneshot should succeed");
        server_task.await.unwrap();

        assert!(matches!(
            resp,
            Some(DaemonToUi::ConfigReloadResult {
                ok: true,
                hotkey_conflict: false,
                ..
            })
        ));
    }

    #[tokio::test]
    async fn rebuild_index_oneshot_awaits_pong() {
        let (client, mut server) = tokio::io::duplex(4096);

        let server_task = tokio::spawn(async move {
            let req = read_frame::<_, UiToDaemon>(&mut server)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(req, UiToDaemon::RebuildIndex);
            write_frame(&mut server, &DaemonToUi::Pong).await.unwrap();
        });

        let resp = send_and_recv_oneshot(client, UiToDaemon::RebuildIndex)
            .await
            .expect("rebuild oneshot should succeed");
        server_task.await.unwrap();
        assert_eq!(resp, Some(DaemonToUi::Pong));
    }

    #[test]
    fn classifies_connect_io_errors_and_validates_toml_in_memory() {
        assert_eq!(
            classify_connect_io_error(std::io::Error::new(ErrorKind::NotFound, "missing")),
            ConnectError::NotRunning
        );
        assert_eq!(
            classify_connect_io_error(std::io::Error::new(
                ErrorKind::ConnectionRefused,
                "refused"
            )),
            ConnectError::NotRunning
        );
        assert!(matches!(
            classify_connect_io_error(std::io::Error::new(
                ErrorKind::PermissionDenied,
                "denied"
            )),
            ConnectError::Other(_)
        ));

        let cfg = Config::default();
        assert!(is_valid_toml_document("hotkey = \"Alt+Space\"\n", &cfg));
        assert!(is_valid_toml_document("\u{feff}# bom\nhotkey = \"Alt+Space\"\n", &cfg));
        assert!(!is_valid_toml_document("this is [broken ===", &cfg));
    }
}
