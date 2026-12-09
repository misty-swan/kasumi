//! UI プロセスのハイブリッドライフサイクル管理（`UiManager`）。
//!
//! - **ウォーム起動:** UI プロセスが生存かつ IPC 接続中なら `AllowSetForegroundWindow` 後に `Show`/`Hide` を送信。
//! - **コールド起動:** UI プロセスが未起動・終了済みなら自身を `--ui` 引数付きで spawn し、IPC 接続後に `Show` を送信。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use kasumi_core::ipc::DaemonToUi;
use kasumi_platform::WindowHelper;
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, Mutex};

struct UiState {
    child: Option<Child>,
    pid: Option<u32>,
    ipc_tx: Option<mpsc::Sender<DaemonToUi>>,
    active_conn_id: u64,
    visible: bool,
    pending_show: bool,
    last_hotkey_at: Option<Instant>,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            child: None,
            pid: None,
            ipc_tx: None,
            active_conn_id: 0,
            visible: false,
            pending_show: false,
            last_hotkey_at: None,
        }
    }
}

/// デーモン側から UI プロセスの起動・表示トグル・IPC プッシュを制御するマネージャー。
pub struct UiManager {
    window_helper: Arc<dyn WindowHelper>,
    state: Mutex<UiState>,
    next_conn_id: AtomicU64,
}

impl UiManager {
    /// 新しい `UiManager` を生成する。
    pub fn new(window_helper: Arc<dyn WindowHelper>) -> Self {
        Self {
            window_helper,
            state: Mutex::new(UiState::default()),
            next_conn_id: AtomicU64::new(1),
        }
    }

    /// グローバルホットキー押下時の処理（ウォーム時はトグル、コールド時は UI プロセスを spawn）。
    pub async fn handle_hotkey(&self) {
        let hotkey_at = Instant::now();
        tracing::info!(event = "hotkey_received", "global hotkey received");

        let mut state = self.state.lock().await;
        Self::reap_exited_child(&mut state);

        // ウォーム起動パス: 既に UI プロセスが IPC 接続済み
        if let Some(tx) = state.ipc_tx.clone() {
            if !tx.is_closed() {
                if state.visible {
                    if tx.send(DaemonToUi::Hide).await.is_ok() {
                        state.visible = false;
                        let elapsed = hotkey_at.elapsed();
                        tracing::info!(
                            event = "ipc_send_hide",
                            pid = ?state.pid,
                            elapsed_us = elapsed.as_micros() as u64,
                            "sent Hide to warm UI process"
                        );
                        return;
                    }
                } else {
                    if let Some(pid) = state.pid {
                        self.window_helper.allow_set_foreground(pid);
                    }
                    if tx.send(DaemonToUi::Show).await.is_ok() {
                        state.visible = true;
                        let elapsed = hotkey_at.elapsed();
                        tracing::info!(
                            event = "ipc_send_show_warm",
                            pid = ?state.pid,
                            elapsed_us = elapsed.as_micros() as u64,
                            "sent Show to warm UI process"
                        );
                        return;
                    }
                }
            }

            // 送信に失敗した場合は接続切れとして状態をリセットし、コールド起動へフォールバック
            state.ipc_tx = None;
            state.visible = false;
        }

        // コールド起動パス: UI プロセスを起動して接続確立後に Show を送る
        state.pending_show = true;
        state.last_hotkey_at = Some(hotkey_at);

        if state.child.is_none() {
            match Self::spawn_ui_process() {
                Ok(child) => {
                    let pid = child.id();
                    state.pid = pid;
                    state.child = Some(child);
                    let elapsed = hotkey_at.elapsed();
                    tracing::info!(
                        event = "ui_process_spawned",
                        pid = ?pid,
                        elapsed_us = elapsed.as_micros() as u64,
                        "spawned UI process (--ui)"
                    );
                }
                Err(err) => {
                    state.pending_show = false;
                    tracing::error!(error = %err, "failed to spawn UI process");
                }
            }
        } else {
            tracing::debug!(
                pid = ?state.pid,
                "UI process is already starting; Show queued for IPC attach"
            );
        }
    }

    /// 新しい UI IPC 接続を登録し、コールド起動待ちの `Show` があれば即座に送信する。
    ///
    /// 返却される接続 ID は、切断時の `detach_client` 呼び出しに渡す。
    pub async fn attach_client(&self, tx: mpsc::Sender<DaemonToUi>) -> u64 {
        let conn_id = self.next_conn_id.fetch_add(1, Ordering::Relaxed);
        let mut state = self.state.lock().await;
        state.ipc_tx = Some(tx.clone());
        state.active_conn_id = conn_id;

        tracing::info!(conn_id, pid = ?state.pid, "UI IPC client attached");

        if state.pending_show {
            state.pending_show = false;
            if let Some(pid) = state.pid {
                self.window_helper.allow_set_foreground(pid);
            }
            if tx.send(DaemonToUi::Show).await.is_ok() {
                state.visible = true;
                let elapsed_us = state
                    .last_hotkey_at
                    .map(|t| t.elapsed().as_micros() as u64)
                    .unwrap_or(0);
                tracing::info!(
                    event = "ipc_send_show_cold",
                    conn_id,
                    pid = ?state.pid,
                    elapsed_us,
                    elapsed_ms = elapsed_us as f64 / 1000.0,
                    "sent Show to newly connected UI process"
                );
            } else {
                state.ipc_tx = None;
                state.visible = false;
            }
        }

        conn_id
    }

    /// UI 側から `WindowHidden` を受け取った際に表示状態を更新する。
    pub async fn on_window_hidden(&self) {
        let mut state = self.state.lock().await;
        state.visible = false;
        tracing::debug!("UI window hidden");
    }

    /// UI 側から `ShutdownNotice`（アイドル終了など）を受け取った際に状態をクリアする。
    pub async fn on_shutdown_notice(&self, conn_id: u64) {
        let mut state = self.state.lock().await;
        if state.active_conn_id == conn_id {
            state.ipc_tx = None;
            state.visible = false;
            state.pending_show = false;
        }
        Self::reap_exited_child(&mut state);
        tracing::info!(conn_id, "received UI shutdown notice");
    }

    /// IPC 接続が切断された際に呼び出す。
    pub async fn detach_client(&self, conn_id: u64) {
        let mut state = self.state.lock().await;
        if state.active_conn_id == conn_id {
            state.ipc_tx = None;
            state.visible = false;
            Self::reap_exited_child(&mut state);
            tracing::info!(conn_id, "UI IPC client detached");
        }
    }

    /// 接続中の UI プロセスへ `DaemonToUi::ConfigUpdated` を通知する。
    pub async fn notify_config_updated(&self, ui_idle_timeout_secs: u64) {
        let tx = {
            let state = self.state.lock().await;
            state.ipc_tx.clone()
        };
        if let Some(tx) = tx {
            if let Err(err) = tx
                .send(DaemonToUi::ConfigUpdated {
                    ui_idle_timeout_secs,
                })
                .await
            {
                tracing::debug!(error = %err, "failed to send ConfigUpdated to UI");
            }
        }
    }

    /// デーモン終了時に接続中の UI へ終了を促し、起動済み子プロセスがあればクリーンアップする。
    pub async fn shutdown(&self) {
        let mut state = self.state.lock().await;
        if let Some(tx) = state.ipc_tx.take() {
            let _ = tx.send(DaemonToUi::Hide).await;
        }
        state.visible = false;
        state.pending_show = false;

        if let Some(mut child) = state.child.take() {
            match child.try_wait() {
                Ok(Some(_)) => {}
                _ => {
                    let _ = child.start_kill();
                    let _ = child.wait().await;
                }
            }
        }
        state.pid = None;
    }

    fn reap_exited_child(state: &mut UiState) {
        if let Some(child) = state.child.as_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    tracing::debug!(?status, pid = ?state.pid, "UI child process exited");
                    state.child = None;
                    state.pid = None;
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::debug!(error = %err, "failed to poll UI child process status");
                    state.child = None;
                    state.pid = None;
                }
            }
        }
    }

    fn spawn_ui_process() -> std::io::Result<Child> {
        let exe = std::env::current_exe()?;
        let mut cmd = Command::new(exe);
        cmd.arg("--ui");
        cmd.stdin(std::process::Stdio::null());
        cmd.spawn()
    }
}
