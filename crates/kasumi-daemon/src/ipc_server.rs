//! デーモン側 IPC サーバー（Windows Named Pipe / Unix Domain Socket）。

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use kasumi_core::error::CoreError;
use kasumi_core::ipc::{ipc_endpoint, read_frame, write_frame, DaemonToUi, UiToDaemon};
use kasumi_core::model::{ExecuteOutcome, Provider, SearchContext, SearchItem};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{mpsc, watch};

use crate::ui_manager::UiManager;

/// UI プロセスとのバイナリ IPC 通信を受け持つサーバー。
pub struct IpcServer {
    providers: Arc<Vec<Arc<dyn Provider>>>,
    ui_manager: Arc<UiManager>,
    max_results: usize,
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
            max_results,
        }
    }

    /// OS に応じたトランスポートで IPC 待ち受けを開始し、`shutdown_rx` が `true` になるまで稼働する。
    pub async fn run(&self, shutdown_rx: watch::Receiver<bool>) -> std::io::Result<()> {
        let endpoint = ipc_endpoint();
        self.run_on_endpoint(&endpoint, shutdown_rx).await
    }

    /// 指定したエンドポイントで IPC サーバーを起動する（テストからも利用可能）。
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
                    // 次のクライアント接続に備えて即座に新しいパイプインスタンスを作成
                    server = ServerOptions::new().create(endpoint)?;

                    let providers = Arc::clone(&self.providers);
                    let ui_manager = Arc::clone(&self.ui_manager);
                    let max_results = self.max_results;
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
                            let max_results = self.max_results;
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
    max_results: usize,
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

    let conn_id = ui_manager.attach_client(tx.clone()).await;

    loop {
        let msg: UiToDaemon = match read_frame(&mut reader).await {
            Ok(Some(msg)) => msg,
            Ok(None) => {
                tracing::debug!(conn_id, "IPC client closed connection cleanly");
                break;
            }
            Err(err) => {
                tracing::debug!(conn_id, error = %err, "IPC read_frame error");
                break;
            }
        };

        match msg {
            UiToDaemon::Search { seq, query } => {
                let items = search_all_providers(&providers, &query, max_results);
                if tx
                    .send(DaemonToUi::SearchResults { seq, items })
                    .await
                    .is_err()
                {
                    break;
                }
            }
            UiToDaemon::Execute { item_id, action_id } => {
                let outcome = execute_across_providers(&providers, &item_id, &action_id);
                if tx
                    .send(DaemonToUi::ExecuteResult { outcome })
                    .await
                    .is_err()
                {
                    break;
                }
            }
            UiToDaemon::WindowHidden => {
                ui_manager.on_window_hidden().await;
            }
            UiToDaemon::ShutdownNotice => {
                ui_manager.on_shutdown_notice(conn_id).await;
                break;
            }
            UiToDaemon::Ping => {
                if tx.send(DaemonToUi::Pong).await.is_err() {
                    break;
                }
            }
        }
    }

    ui_manager.detach_client(conn_id).await;
    drop(tx);
    let _ = writer_handle.await;
}

/// 全登録 `Provider` に検索を問い合わせ、スコア降順でマージして上位 `max_results` 件を返す。
pub fn search_all_providers(
    providers: &[Arc<dyn Provider>],
    query: &str,
    max_results: usize,
) -> Vec<SearchItem> {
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
) -> ExecuteOutcome {
    for provider in providers {
        match provider.execute(item_id, action_id) {
            Ok(outcome) => return outcome,
            Err(CoreError::NotFound(_)) => continue,
            Err(err) => {
                tracing::warn!(
                    provider = provider.id(),
                    item_id,
                    action_id,
                    error = %err,
                    "provider execute failed"
                );
                return ExecuteOutcome::KeepOpen;
            }
        }
    }

    tracing::warn!(item_id, action_id, "no provider handled execute request");
    ExecuteOutcome::KeepOpen
}
