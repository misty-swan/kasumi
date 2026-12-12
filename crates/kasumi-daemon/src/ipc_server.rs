//! デーモン側 IPC サーバー（Windows Named Pipe / Unix Domain Socket）。

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use kasumi_core::error::CoreError;
use kasumi_core::ipc::{ipc_endpoint, read_frame, write_frame, DaemonToUi, UiToDaemon};
use kasumi_core::model::{ExecuteOutcome, Provider, SearchContext, SearchItem};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, watch};

use crate::ui_manager::UiManager;

/// UI プロセスおよびワンショット CLI とのバイナリ IPC 通信を受け持つサーバー。
pub struct IpcServer {
    providers: Arc<Vec<Arc<dyn Provider>>>,
    ui_manager: Arc<UiManager>,
    max_results: Arc<AtomicUsize>,
}

impl IpcServer {
    /// 新しい `IpcServer` を構築する。
    pub fn new(
        providers: Arc<Vec<Arc<dyn Provider>>>,
        ui_manager: Arc<UiManager>,
        max_results: usize,
    ) -> Self {
        Self {
            providers,
            ui_manager,
            max_results: Arc::new(AtomicUsize::new(max_results)),
        }
    }

    /// 検索結果の最大返却件数を動的に更新する（設定ホットリロード用）。
    pub fn set_max_results(&self, max_results: usize) {
        self.max_results.store(max_results, Ordering::Relaxed);
    }

    /// 現在設定されている検索結果の最大返却件数を返す。
    pub fn max_results(&self) -> usize {
        self.max_results.load(Ordering::Relaxed)
    }

    /// OS に応じたトランスポートで IPC 待ち受けを開始し、`shutdown_rx` が `true` になるまで稼働する。
    pub async fn run(&self, shutdown_rx: watch::Receiver<bool>) -> std::io::Result<()> {
        let endpoint = ipc_endpoint();
        self.run_on_endpoint(&endpoint, shutdown_rx).await
    }

    /// 指定したエンドポイントで IPC サーバーを起動する（Windows Named Pipe）。
    #[cfg(windows)]
    pub async fn run_on_endpoint(
        &self,
        endpoint: &str,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> std::io::Result<()> {
        use tokio::net::windows::named_pipe::ServerOptions;

        let mut server = ServerOptions::new()
            .first_pipe_instance(true)
            .create(endpoint)?;

        tracing::info!(endpoint, "IPC Named Pipe server listening");

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                res = server.connect() => {
                    res?;
                    let connected = server;
                    server = kasumi_platform::windows::create_restricted_named_pipe_raw(endpoint, false).and_then(|raw_owned| {
                    use std::os::windows::io::IntoRawHandle;
                    unsafe { tokio::net::windows::named_pipe::NamedPipeServer::from_raw_handle(raw_owned.into_raw_handle()) }
                })?;

                    let providers = Arc::clone(&self.providers);
                    let ui_manager = Arc::clone(&self.ui_manager);
                    let max_results = Arc::clone(&self.max_results);
                    tokio::spawn(async move {
                        handle_connection(connected, providers, ui_manager, max_results).await;
                    });
                }
            }
        }

        tracing::info!(endpoint, "IPC Named Pipe server stopped");
        Ok(())
    }

    /// 指定したエンドポイントで IPC サーバーを起動する（Unix Domain Socket）。
    #[cfg(unix)]
    pub async fn run_on_endpoint(
        &self,
        endpoint: &str,
        mut shutdown_rx: watch::Receiver<bool>,
    ) -> std::io::Result<()> {
        use std::path::Path;
        use tokio::net::UnixListener;

        let socket_path = Path::new(endpoint);
        if let Some(parent) = socket_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        if socket_path.exists() {
            if let Err(err) = std::fs::remove_file(socket_path) {
                tracing::warn!(
                    path = %socket_path.display(),
                    error = %err,
                    "failed to remove stale Unix domain socket"
                );
            }
        }

        let listener = UnixListener::bind(socket_path)?;
        tracing::info!(endpoint, "IPC Unix Domain Socket server listening");

        loop {
            if *shutdown_rx.borrow() {
                break;
            }

            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                res = listener.accept() => {
                    match res {
                        Ok((stream, _addr)) => {
                            let providers = Arc::clone(&self.providers);
                            let ui_manager = Arc::clone(&self.ui_manager);
                            let max_results = Arc::clone(&self.max_results);
                            tokio::spawn(async move {
                                handle_connection(stream, providers, ui_manager, max_results).await;
                            });
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "failed to accept Unix IPC connection");
                        }
                    }
                }
            }
        }

        let _ = std::fs::remove_file(socket_path);
        tracing::info!(endpoint, "IPC Unix Domain Socket server stopped");
        Ok(())
    }
}

async fn handle_connection<S>(
    stream: S,
    providers: Arc<Vec<Arc<dyn Provider>>>,
    ui_manager: Arc<UiManager>,
    max_results: Arc<AtomicUsize>,
) where
    S: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut reader, mut writer) = tokio::io::split(stream);
    let (tx, mut rx) = mpsc::channel::<DaemonToUi>(64);

    let writer_handle = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if let Err(err) = write_frame(&mut writer, &msg).await {
                tracing::debug!(error = %err, "IPC write_frame ended");
                break;
            }
        }
    });

    let mut attached_conn_id: Option<u64> = None;

    loop {
        let msg: UiToDaemon = match {
            const UNATTACHED_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);
            if attached_conn_id.is_none() {
                match tokio::time::timeout(UNATTACHED_IDLE_TIMEOUT, read_frame(&mut reader)).await {
                    Ok(res) => res,
                    Err(_) => break,
                }
            } else {
                read_frame(&mut reader).await
            }
        } {
            Ok(Some(msg)) => msg,
            Ok(None) => {
                tracing::debug!(?attached_conn_id, "IPC client closed connection cleanly");
                break;
            }
            Err(err) => {
                tracing::debug!(?attached_conn_id, error = %err, "IPC read_frame error");
                break;
            }
        };

        match msg {
            UiToDaemon::RegisterUi => {
                if attached_conn_id.is_none() {
                    attached_conn_id = Some(ui_manager.attach_client(tx.clone()).await);
                }
            }
            UiToDaemon::TriggerShow => {
                ui_manager.show_launcher().await;
                if tx.send(DaemonToUi::Pong).await.is_err() {
                    break;
                }
            }
            UiToDaemon::TriggerToggle => {
                ui_manager.handle_hotkey().await;
                if tx.send(DaemonToUi::Pong).await.is_err() {
                    break;
                }
            }
            UiToDaemon::Search { seq, query } => {
                let limit = max_results.load(Ordering::Relaxed);
                let items = search_all_providers(&providers, &query, limit);
                if tx
                    .send(DaemonToUi::SearchResults { seq, items })
                    .await
                    .is_err()
                {
                    break;
                }
            }
            UiToDaemon::Execute {
                item_id,
                action_id,
                query,
            } => {
                let reply = match execute_across_providers(&providers, &item_id, &action_id, &query)
                {
                    Ok(outcome) => DaemonToUi::ExecuteResult { outcome },
                    Err(err) => DaemonToUi::ExecuteError {
                        message: err.to_string(),
                    },
                };
                if tx.send(reply).await.is_err() {
                    break;
                }
            }
            UiToDaemon::WindowHidden => {
                if let Some(cid) = attached_conn_id {
                    ui_manager.on_window_hidden_for(cid).await;
                } else {
                    ui_manager.on_window_hidden().await;
                }
            }
            UiToDaemon::ShutdownNotice => {
                if let Some(cid) = attached_conn_id {
                    ui_manager.on_shutdown_notice(cid).await;
                }
                break;
            }
            UiToDaemon::Ping => {
                if tx.send(DaemonToUi::Pong).await.is_err() {
                    break;
                }
            }
        }
    }

    if let Some(cid) = attached_conn_id {
        ui_manager.detach_client(cid).await;
    }
    drop(tx);
    let _ = writer_handle.await;
}

/// 全登録 `Provider` に検索を問い合わせ、スコア降順でマージして上位 `max_results` 件を返す。
pub fn search_all_providers(
    providers: &[Arc<dyn Provider>],
    query: &str,
    max_results: usize,
) -> Vec<SearchItem> {
    if max_results == 0 {
        return Vec::new();
    }

    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let ctx = SearchContext {
        max_results,
        now_unix,
    };

    let mut merged: Vec<SearchItem> = Vec::new();
    for provider in providers {
        merged.extend(provider.search(query, &ctx));
    }

    merged.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            .then_with(|| a.title.cmp(&b.title))
            .then_with(|| a.id.cmp(&b.id))
    });
    merged.truncate(max_results);
    merged
}

fn execute_across_providers(
    providers: &[Arc<dyn Provider>],
    item_id: &str,
    action_id: &str,
    query: &str,
) -> Result<ExecuteOutcome, CoreError> {
    let mut last_not_found: Option<CoreError> = None;

    for provider in providers {
        match provider.execute_with_query(item_id, action_id, query) {
            Ok(outcome) => return Ok(outcome),
            Err(err @ CoreError::NotFound(_)) => {
                last_not_found = Some(err);
                continue;
            }
            Err(err) => {
                tracing::warn!(
                    provider = provider.id(),
                    item_id,
                    action_id,
                    error = %err,
                    "provider execute failed"
                );
                return Err(err);
            }
        }
    }

    tracing::warn!(item_id, action_id, "no provider handled execute request");
    Err(last_not_found.unwrap_or_else(|| {
        CoreError::NotFound(format!("対象アイテムが見つかりません: {item_id}"))
    }))
}
