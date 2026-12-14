//! UI プロセスのハイブリッドライフサイクル管理（`UiManager`）。
//!
//! - **ウォーム起動:** UI プロセスが生存かつ IPC 接続中なら `AllowSetForegroundWindow` 後に `Show`/`Hide` を送信。
//! - **コールド起動:** UI プロセスが未起動・終了済みなら自身を `--ui` 引数付きで spawn。
//! - **バックグラウンド・プリウォーム:** 初回スキャン完了後に `--ui --hidden` で静かに起動し、初回ホットキー押下を即応化する。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use kasumi_core::config::Config;
use kasumi_core::ipc::DaemonToUi;
use kasumi_core::model::MonitorPolicy;
use kasumi_platform::WindowHelper;
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, Mutex};

/// ホットキー連打による連続トグルを抑止するデバウンス時間。
const HOTKEY_DEBOUNCE: Duration = Duration::from_millis(150);

/// コールド起動した UI プロセスから IPC 接続が来ない場合にハングとみなすタイムアウト。
const UI_STARTUP_TIMEOUT: Duration = Duration::from_secs(10);

/// 異常状態の UI 子プロセスを強制終了する際に待機する最大時間。
const CHILD_KILL_WAIT_TIMEOUT: Duration = Duration::from_millis(500);

/// UI プロセスへの `ConfigUpdated` 送信で `control_task` がハングするのを防ぐタイムアウト。
const CONFIG_UPDATE_SEND_TIMEOUT: Duration = Duration::from_millis(200);

struct UiState {
    child: Option<Child>,
    pid: Option<u32>,
    spawned_at: Option<Instant>,
    spawned_hidden: bool,
    ipc_tx: Option<mpsc::Sender<DaemonToUi>>,
    active_conn_id: u64,
    visible: bool,
    pending_show: bool,
    last_hotkey_at: Option<Instant>,
    last_cold_hotkey_at: Option<Instant>,
    ui_idle_timeout_secs: u64,
    ui_trim_after_secs: u64,
    reset_ime_on_show: bool,
    monitor_policy: MonitorPolicy,
    theme: kasumi_core::ThemePreference,
}

impl UiState {
    fn from_config(config: &Config) -> Self {
        Self {
            child: None,
            pid: None,
            spawned_at: None,
            spawned_hidden: false,
            ipc_tx: None,
            active_conn_id: 0,
            visible: false,
            pending_show: false,
            last_hotkey_at: None,
            last_cold_hotkey_at: None,
            ui_idle_timeout_secs: config.ui_idle_timeout_secs,
            ui_trim_after_secs: config.ui_trim_after_secs,
            reset_ime_on_show: config.reset_ime_on_show,
            monitor_policy: config.monitor_policy,
            theme: config.theme,
        }
    }
}

impl Default for UiState {
    fn default() -> Self {
        Self::from_config(&Config::default())
    }
}

/// デーモン側から UI プロセスの起動・表示トグル・IPC プッシュを制御するマネージャー。
pub struct UiManager {
    window_helper: Arc<dyn WindowHelper>,
    config_path: Option<PathBuf>,
    state: Mutex<UiState>,
    next_conn_id: AtomicU64,
}

impl UiManager {
    /// デフォルト設定で新しい `UiManager` を生成する（テスト互換用）。
    pub fn new(window_helper: Arc<dyn WindowHelper>) -> Self {
        Self::with_config(window_helper, None, &Config::default())
    }

    /// 設定パスと初期 `Config` を指定して `UiManager` を生成する。
    pub fn with_config(
        window_helper: Arc<dyn WindowHelper>,
        config_path: Option<PathBuf>,
        config: &Config,
    ) -> Self {
        Self {
            window_helper,
            config_path,
            state: Mutex::new(UiState::from_config(config)),
            next_conn_id: AtomicU64::new(1),
        }
    }

    /// UI 子プロセスが未起動の場合に `--ui --hidden` でバックグラウンド・プリウォームを行う。
    pub async fn prewarm_hidden(&self) {
        let mut state = self.state.lock().await;
        Self::reap_exited_child(&mut state);

        if state.ipc_tx.as_ref().is_some_and(|tx| !tx.is_closed()) || state.child.is_some() {
            return;
        }

        match Self::spawn_ui_process(self.config_path.as_deref(), true) {
            Ok(child) => {
                let pid = child.id();
                state.pid = pid;
                state.child = Some(child);
                state.spawned_at = Some(Instant::now());
                state.spawned_hidden = true;
                state.pending_show = false;
                tracing::info!(
                    event = "ui_process_prewarmed",
                    pid = ?pid,
                    "prewarmed hidden UI process (--ui --hidden)"
                );
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to prewarm hidden UI process");
            }
        }
    }

    /// ランチャーの表示・前面フォーカスを常に要求する。
    pub async fn show_launcher(&self) {
        let now = Instant::now();
        let mut state = self.state.lock().await;

        Self::reap_exited_child(&mut state);

        if let Some(tx) = state.ipc_tx.clone() {
            if !tx.is_closed() && self.send_show(&mut state, &tx).await {
                tracing::info!(
                    event = "ipc_send_show_direct",
                    pid = ?state.pid,
                    "sent Show to warm UI process via show_launcher"
                );
                return;
            }

            tracing::warn!(
                pid = ?state.pid,
                "warm UI IPC channel unavailable during show_launcher; resetting state"
            );
            state.ipc_tx = None;
            state.visible = false;
            Self::reap_exited_child(&mut state);
            if state.child.is_some() {
                Self::terminate_child(&mut state).await;
            }
        }

        self.spawn_or_queue_cold_show(&mut state, now).await;
    }

    /// グローバルホットキー押下時の処理（ウォーム時はトグル/再フォーカス、コールド時は spawn）。
    pub async fn handle_hotkey(&self) {
        let hotkey_at = Instant::now();
        let mut state = self.state.lock().await;

        if let Some(last) = state.last_hotkey_at {
            let since_last = hotkey_at.saturating_duration_since(last);
            if since_last < HOTKEY_DEBOUNCE {
                tracing::debug!(
                    event = "hotkey_debounced",
                    elapsed_ms = since_last.as_millis() as u64,
                    "ignoring rapid hotkey press within debounce window"
                );
                return;
            }
        }
        state.last_hotkey_at = Some(hotkey_at);
        tracing::info!(event = "hotkey_received", "global hotkey received");

        Self::reap_exited_child(&mut state);

        if let Some(tx) = state.ipc_tx.clone() {
            if !tx.is_closed() {
                if state.visible {
                    let lost_focus = state
                        .pid
                        .is_some_and(|pid| !self.window_helper.is_pid_foreground(pid));
                    if lost_focus {
                        if self.send_show(&mut state, &tx).await {
                            tracing::info!(
                                event = "ipc_send_show_refocus",
                                pid = ?state.pid,
                                elapsed_us = hotkey_at.elapsed().as_micros() as u64,
                                "refocused warm UI process that was in background"
                            );
                            return;
                        }
                    } else if tx.send(DaemonToUi::Hide).await.is_ok() {
                        state.visible = false;
                        tracing::info!(
                            event = "ipc_send_hide",
                            pid = ?state.pid,
                            elapsed_us = hotkey_at.elapsed().as_micros() as u64,
                            "sent Hide to warm UI process"
                        );
                        return;
                    }
                } else if self.send_show(&mut state, &tx).await {
                    tracing::info!(
                        event = "ipc_send_show_warm",
                        pid = ?state.pid,
                        elapsed_us = hotkey_at.elapsed().as_micros() as u64,
                        "sent Show to warm UI process"
                    );
                    return;
                }
            }

            tracing::warn!(
                pid = ?state.pid,
                "warm UI IPC channel unavailable; resetting state for cold restart"
            );
            state.ipc_tx = None;
            state.visible = false;
            Self::reap_exited_child(&mut state);
            if state.child.is_some() {
                Self::terminate_child(&mut state).await;
            }
        }

        self.spawn_or_queue_cold_show(&mut state, hotkey_at).await;
    }

    async fn spawn_or_queue_cold_show(&self, state: &mut UiState, triggered_at: Instant) {
        state.pending_show = true;
        state.last_cold_hotkey_at = Some(triggered_at);

        if state.child.is_some() {
            let timed_out = state
                .spawned_at
                .map(|t| triggered_at.saturating_duration_since(t) >= UI_STARTUP_TIMEOUT)
                .unwrap_or(false);
            if timed_out {
                tracing::warn!(
                    pid = ?state.pid,
                    timeout_secs = UI_STARTUP_TIMEOUT.as_secs(),
                    "UI process did not connect via IPC in time; restarting"
                );
                Self::terminate_child(state).await;
            }
        }

        if state.child.is_none() {
            match Self::spawn_ui_process(self.config_path.as_deref(), false) {
                Ok(child) => {
                    let pid = child.id();
                    state.pid = pid;
                    state.child = Some(child);
                    state.spawned_at = Some(Instant::now());
                    state.spawned_hidden = false;
                    tracing::info!(
                        event = "ui_process_spawned",
                        pid = ?pid,
                        elapsed_us = triggered_at.elapsed().as_micros() as u64,
                        "spawned UI process (--ui)"
                    );
                }
                Err(err) => {
                    state.pending_show = false;
                    tracing::error!(error = %err, "failed to spawn UI process");
                }
            }
        } else {
            tracing::debug!(pid = ?state.pid, "UI process is already starting; Show queued");
        }
    }

    /// 新しい UI IPC 接続を登録し、UI 設定の初期同期および必要に応じた `Show` 送信を行う。
    pub async fn attach_client(&self, tx: mpsc::Sender<DaemonToUi>) -> u64 {
        let conn_id = self.next_conn_id.fetch_add(1, Ordering::Relaxed);
        let mut state = self.state.lock().await;

        Self::reap_exited_child(&mut state);

        if let Some(old_tx) = state.ipc_tx.replace(tx.clone()) {
            let _ = old_tx.send(DaemonToUi::Quit);
        }
        state.active_conn_id = conn_id;
        state.visible = false;
        state.spawned_at = None;

        tracing::info!(conn_id, pid = ?state.pid, "UI IPC client attached");

        let cfg_msg = DaemonToUi::ConfigUpdated {
            ui_idle_timeout_secs: state.ui_idle_timeout_secs,
            reset_ime_on_show: state.reset_ime_on_show,
            monitor_policy: state.monitor_policy,
            theme: state.theme,
            ui_trim_after_secs: state.ui_trim_after_secs,
        };
        if let Err(err) = tx.send(cfg_msg).await {
            tracing::debug!(conn_id, error = %err, "failed to send initial ConfigUpdated to UI");
        }

        if state.pending_show {
            state.pending_show = false;
            if state.spawned_hidden {
                state.spawned_hidden = false;
                if self.send_show(&mut state, &tx).await {
                    let elapsed_us = state
                        .last_cold_hotkey_at
                        .map(|t| t.elapsed().as_micros() as u64)
                        .unwrap_or(0);
                    tracing::info!(
                        event = "ipc_send_show_prewarm",
                        conn_id,
                        pid = ?state.pid,
                        elapsed_us,
                        "sent Show to prewarmed hidden UI process"
                    );
                }
            } else {
                if let Some(pid) = state.pid {
                    self.window_helper.allow_set_foreground(pid);
                }
                state.visible = true;
                tracing::info!(
                    event = "cold_visible_attached",
                    conn_id,
                    pid = ?state.pid,
                    "attached visible cold-started UI without redundant Show"
                );
            }
        }
        state.spawned_hidden = false;

        conn_id
    }

    /// UI 側から `WindowHidden` を受け取った際に表示状態を更新する。
    pub async fn on_window_hidden(&self) {
        let mut state = self.state.lock().await;
        state.visible = false;
        tracing::debug!("UI window hidden");
    }

    /// 特定の IPC 接続から `WindowHidden` を受け取った際に表示状態を更新する。
    pub async fn on_window_hidden_for(&self, conn_id: u64) {
        let mut state = self.state.lock().await;
        if state.active_conn_id == conn_id {
            state.visible = false;
            tracing::debug!(conn_id, "UI window hidden");
        }
    }

    /// UI 側から `ShutdownNotice`（アイドル終了など）を受け取った際に状態をクリアする。
    pub async fn on_shutdown_notice(&self, conn_id: u64) {
        let mut state = self.state.lock().await;
        if state.active_conn_id == conn_id {
            state.ipc_tx = None;
            state.visible = false;
            state.pending_show = false;
            state.spawned_hidden = false;
        }
        if let Some(child) = state.child.take() { spawn_reap_child(child); }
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

    /// 内部保持している UI 設定を更新し、接続中の UI プロセスへ `DaemonToUi::ConfigUpdated` を通知する。
    pub async fn notify_config_updated(
        &self,
        ui_idle_timeout_secs: u64,
        reset_ime_on_show: bool,
        monitor_policy: MonitorPolicy,
    ) {
        let theme = self.state.lock().await.theme;
        self.notify_config_updated_with_theme(
            ui_idle_timeout_secs,
            reset_ime_on_show,
            monitor_policy,
            theme,
        )
        .await;
    }

    pub async fn notify_config_updated_with_theme(
        &self,
        ui_idle_timeout_secs: u64,
        reset_ime_on_show: bool,
        monitor_policy: MonitorPolicy,
        theme: kasumi_core::ThemePreference,
    ) {
        let ui_trim_after_secs = self.state.lock().await.ui_trim_after_secs;
        self.notify_config_updated_full(
            ui_idle_timeout_secs,
            ui_trim_after_secs,
            reset_ime_on_show,
            monitor_policy,
            theme,
        )
        .await;
    }

    /// 内部保持している全 UI 設定を更新し、接続中の UI プロセスへ `DaemonToUi::ConfigUpdated` を通知する。
    pub async fn notify_config_updated_full(
        &self,
        ui_idle_timeout_secs: u64,
        ui_trim_after_secs: u64,
        reset_ime_on_show: bool,
        monitor_policy: MonitorPolicy,
        theme: kasumi_core::ThemePreference,
    ) {
        let tx = {
            let mut state = self.state.lock().await;
            state.ui_idle_timeout_secs = ui_idle_timeout_secs;
            state.ui_trim_after_secs = ui_trim_after_secs;
            state.reset_ime_on_show = reset_ime_on_show;
            state.monitor_policy = monitor_policy;
            state.theme = theme;
            state.ipc_tx.clone()
        };
        if let Some(tx) = tx {
            let msg = DaemonToUi::ConfigUpdated {
                ui_idle_timeout_secs,
                reset_ime_on_show,
                monitor_policy,
                theme,
                ui_trim_after_secs,
            };
            match tokio::time::timeout(CONFIG_UPDATE_SEND_TIMEOUT, tx.send(msg)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    tracing::debug!(error = %err, "failed to send ConfigUpdated to UI");
                }
                Err(_) => {
                    tracing::warn!(
                        timeout_ms = CONFIG_UPDATE_SEND_TIMEOUT.as_millis() as u64,
                        "timed out sending ConfigUpdated to UI"
                    );
                }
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
        state.spawned_hidden = false;
        Self::terminate_child(&mut state).await;
    }

    async fn send_show(&self, state: &mut UiState, tx: &mpsc::Sender<DaemonToUi>) -> bool {
        if let Some(pid) = state.pid {
            self.window_helper.allow_set_foreground(pid);
        }
        if tx.send(DaemonToUi::Show).await.is_ok() {
            state.visible = true;
            true
        } else {
            state.ipc_tx = None;
            state.visible = false;
            false
        }
    }

    fn reap_exited_child(state: &mut UiState) -> bool {
        if let Some(child) = state.child.as_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    if status.success() {
                        tracing::info!(?status, pid = ?state.pid, "UI child process exited");
                    } else {
                        tracing::warn!(?status, pid = ?state.pid, "UI child process exited abnormally");
                    }
                    state.child = None;
                    state.pid = None;
                    state.spawned_at = None;
                    state.spawned_hidden = false;
                    state.ipc_tx = None;
                    state.visible = false;
                    return true;
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::warn!(error = %err, pid = ?state.pid, "failed to poll UI child status");
                    state.child = None;
                    state.pid = None;
                    state.spawned_at = None;
                    state.spawned_hidden = false;
                    state.ipc_tx = None;
                    state.visible = false;
                    return true;
                }
            }
        }
        false
    }

    async fn terminate_child(state: &mut UiState) {
        if let Some(mut child) = state.child.take() {
            let pid = state.pid;
            if !matches!(child.try_wait(), Ok(Some(_))) {
                let _ = child.start_kill();
                if tokio::time::timeout(CHILD_KILL_WAIT_TIMEOUT, child.wait())
                    .await
                    .is_err()
                {
                    tracing::warn!(?pid, "timed out waiting for killed UI child process");
                }
            }
        }
        state.pid = None;
        state.spawned_at = None;
        state.spawned_hidden = false;
        state.ipc_tx = None;
        state.visible = false;
    }

    fn spawn_ui_process(config_path: Option<&Path>, hidden: bool) -> std::io::Result<Child> {
        let exe = std::env::current_exe()?;
        let mut cmd = Command::new(exe);
        cmd.arg("--ui");
        if let Some(path) = config_path {
            cmd.arg("--config").arg(path);
        }
        if hidden {
            cmd.arg("--hidden");
        }
        cmd.stdin(std::process::Stdio::null());
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd.spawn()
    }
}

/// 設定 GUI プロセス（`--settings`）を非同期で起動する。
pub fn spawn_settings_process(config_path: Option<&Path>) -> Result<(), String> {
    let exe = std::env::current_exe()
        .map_err(|err| format!("実行ファイルのパス取得に失敗しました: {err}"))?;
    let mut cmd = Command::new(exe);
    cmd.arg("--settings");
    if let Some(path) = config_path {
        cmd.arg("--config").arg(path);
    }
    cmd.stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("設定ウィンドウの起動に失敗しました: {err}"))?;
    if let Some(pid) = child.id() {
        kasumi_platform::default_window_helper().allow_set_foreground(pid);
    }
    tokio::spawn(async move {
        if let Err(err) = child.wait().await {
            tracing::debug!(error = %err, "failed waiting for settings child process");
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use raw_window_handle::RawWindowHandle;
    use std::sync::atomic::AtomicBool;

    struct TestWindowHelper {
        foreground: AtomicBool,
        allowed_pids: std::sync::Mutex<Vec<u32>>,
    }

    impl TestWindowHelper {
        fn new(foreground: bool) -> Self {
            Self {
                foreground: AtomicBool::new(foreground),
                allowed_pids: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    impl WindowHelper for TestWindowHelper {
        fn turn_off_ime(&self, _h: RawWindowHandle) {}
        fn force_foreground(&self, _h: RawWindowHandle) {}
        fn allow_set_foreground(&self, pid: u32) {
            self.allowed_pids.lock().unwrap().push(pid);
        }
        fn configure_tool_window(&self, _h: RawWindowHandle) {}
        fn is_pid_foreground(&self, _pid: u32) -> bool {
            self.foreground.load(Ordering::SeqCst)
        }
    }

    #[tokio::test]
    async fn cold_visible_attach_skips_redundant_show_and_prewarm_sends_show() {
        let helper = Arc::new(TestWindowHelper::new(true));
        let mgr = UiManager::new(helper.clone());

        // Cold visible state: pending_show = true, spawned_hidden = false
        {
            let mut st = mgr.state.lock().await;
            st.pid = Some(1234);
            st.pending_show = true;
            st.spawned_hidden = false;
        }
        let (tx, mut rx) = mpsc::channel(8);
        let _cid = mgr.attach_client(tx).await;
        assert!(matches!(rx.try_recv(), Ok(DaemonToUi::ConfigUpdated { .. })));
        assert!(rx.try_recv().is_err(), "Show must NOT be sent on visible cold start");
        assert_eq!(*helper.allowed_pids.lock().unwrap(), vec![1234]);
        assert!(mgr.state.lock().await.visible);

        // Prewarm hidden state: pending_show = true, spawned_hidden = true
        {
            let mut st = mgr.state.lock().await;
            st.pid = Some(5678);
            st.pending_show = true;
            st.spawned_hidden = true;
        }
        let (tx2, mut rx2) = mpsc::channel(8);
        let _cid2 = mgr.attach_client(tx2).await;
        assert!(matches!(rx2.try_recv(), Ok(DaemonToUi::ConfigUpdated { .. })));
        assert_eq!(rx2.try_recv().ok(), Some(DaemonToUi::Show));
    }

    #[tokio::test]
    async fn hotkey_refocuses_background_visible_window_instead_of_hiding() {
        let helper = Arc::new(TestWindowHelper::new(false));
        let mgr = UiManager::new(helper.clone());
        let (tx, mut rx) = mpsc::channel(8);
        let _cid = mgr.attach_client(tx).await;
        let _ = rx.recv().await; // initial ConfigUpdated

        {
            let mut st = mgr.state.lock().await;
            st.pid = Some(9999);
            st.visible = true;
        }

        // Not foreground -> sends Show (refocus)
        mgr.handle_hotkey().await;
        assert_eq!(rx.try_recv().ok(), Some(DaemonToUi::Show));
        assert!(mgr.state.lock().await.visible);

        // Wait past debounce, now foreground -> sends Hide
        tokio::time::sleep(HOTKEY_DEBOUNCE + Duration::from_millis(10)).await;
        helper.foreground.store(true, Ordering::SeqCst);
        mgr.handle_hotkey().await;
        assert_eq!(rx.try_recv().ok(), Some(DaemonToUi::Hide));
        assert!(!mgr.state.lock().await.visible);
    }

    #[tokio::test]
    async fn config_updated_includes_ui_trim_after_secs() {
        let helper = Arc::new(TestWindowHelper::new(true));
        let mut cfg = Config::default();
        cfg.ui_trim_after_secs = 90;
        let mgr = UiManager::with_config(helper, None, &cfg);

        let (tx, mut rx) = mpsc::channel(8);
        let _cid = mgr.attach_client(tx).await;
        match rx.try_recv() {
            Ok(DaemonToUi::ConfigUpdated {
                ui_trim_after_secs, ..
            }) => assert_eq!(ui_trim_after_secs, 90),
            other => panic!("unexpected initial ConfigUpdated: {other:?}"),
        }

        mgr.notify_config_updated_full(
            1200,
            45,
            false,
            MonitorPolicy::Primary,
            kasumi_core::ThemePreference::Dark,
        )
        .await;
        match rx.try_recv() {
            Ok(DaemonToUi::ConfigUpdated {
                ui_idle_timeout_secs,
                ui_trim_after_secs,
                reset_ime_on_show,
                monitor_policy,
                theme,
            }) => {
                assert_eq!(ui_idle_timeout_secs, 1200);
                assert_eq!(ui_trim_after_secs, 45);
                assert!(!reset_ime_on_show);
                assert_eq!(monitor_policy, MonitorPolicy::Primary);
                assert_eq!(theme, kasumi_core::ThemePreference::Dark);
            }
            other => panic!("unexpected updated ConfigUpdated: {other:?}"),
        }
    }

    #[tokio::test]
    async fn notify_config_updated_full_does_not_hang_when_channel_is_full() {
        let helper = Arc::new(TestWindowHelper::new(true));
        let mgr = UiManager::new(helper);
        let (tx, _rx) = mpsc::channel(1);
        // attach_client が初回の ConfigUpdated を 1 件送り、チャネルを満杯にする
        let _cid = mgr.attach_client(tx).await;

        let started = Instant::now();
        mgr.notify_config_updated_full(
            900,
            30,
            true,
            MonitorPolicy::Cursor,
            kasumi_core::ThemePreference::Light,
        )
        .await;
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_secs(2),
            "notify_config_updated_full should time out quickly instead of hanging (elapsed={elapsed:?})"
        );

        let st = mgr.state.lock().await;
        assert_eq!(st.ui_idle_timeout_secs, 900);
        assert_eq!(st.ui_trim_after_secs, 30);
        assert_eq!(st.theme, kasumi_core::ThemePreference::Light);
    }
}


fn spawn_reap_child(mut child: tokio::process::Child) {
    tokio::spawn(async move {
        if tokio::time::timeout(std::time::Duration::from_secs(2), child.wait())
            .await
            .is_err()
        {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
    });
}
