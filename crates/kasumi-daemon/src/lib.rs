//! Kasumi 常駐デーモン本体（`kasumi-daemon`）。
//!
//! GUI ライブラリや `kasumi-ui` には一切依存せず、以下の責務を統合する:
//! - 設定読み込み・SQLite（WAL）からの即時ロード
//! - バックグラウンドでのアプリスキャン・ファイル監視・アイコンキャッシュ生成
//! - グローバルホットキー待機と UI プロセスのハイブリッドライフサイクル管理
//! - Named Pipe / Unix Domain Socket によるバイナリ IPC サーバー

pub mod icon_cache;
pub mod ipc_server;
pub mod provider;
pub mod ui_manager;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kasumi_core::config::{
    config_path as default_config_path, db_path, icons_dir, load_config,
    save_default_config_if_missing, Config,
};
use kasumi_core::db::Database;
use kasumi_core::model::Provider;
use kasumi_platform::{
    default_hotkey_listener, default_icon_extractor, default_launcher, default_scanner,
    default_tray_icon, default_window_helper, should_exclude_entry, AppScanner, FileWatcher,
    HotkeyHandle, HotkeySpec, TrayAction, TrayHandle,
};
use tokio::sync::{mpsc, watch};

use crate::icon_cache::IconCacheManager;
use crate::ipc_server::IpcServer;
use crate::provider::AppProvider;
use crate::ui_manager::UiManager;

/// ファイル監視イベントをまとめるデバウンス待機時間（連続イベント収束待ち）。
const RESCAN_DEBOUNCE: Duration = Duration::from_millis(750);
/// 連続イベントが止まらない場合でも再スキャンを実行する最大待機上限。
const MAX_RESCAN_DEBOUNCE: Duration = Duration::from_secs(3);

/// スキャン実行中フラグをスコープ終了時に確実に解除する RAII ガード。
struct FlagGuard<'a>(&'a AtomicBool);

impl Drop for FlagGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// 常駐デーモンを起動し、`Ctrl+C` シグナルを受信するまで稼働させる。
pub async fn run_daemon(
    config_path: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    // 1. 設定ファイル読み込み（無ければデフォルト生成）
    let resolved_config_path = config_path.unwrap_or_else(default_config_path);
    save_default_config_if_missing(&resolved_config_path)?;
    let config = load_config(Some(&resolved_config_path))?;
    tracing::info!(
        config_path = %resolved_config_path.display(),
        hotkey = %config.hotkey,
        max_results = config.max_results,
        "loaded daemon configuration"
    );

    // 2. SQLite オープン（WAL モード）および初期キャッシュの即時ロード
    let sqlite_path = db_path();
    let db = Arc::new(Mutex::new(Database::open(&sqlite_path)?));
    let (initial_apps, initial_usage) = {
        let guard = db.lock().unwrap_or_else(|e| e.into_inner());
        let apps = guard.list_apps()?;
        let usage = guard.load_all_usage()?;
        (apps, usage)
    };
    tracing::info!(
        db_path = %sqlite_path.display(),
        cached_apps = initial_apps.len(),
        usage_records = initial_usage.len(),
        "loaded initial state from SQLite"
    );

    // 3. プラットフォーム実装・プロバイダ・各マネージャー構築
    let icons_cache_dir = icons_dir();
    let scanner = default_scanner();
    let icon_extractor = default_icon_extractor();
    let launcher = default_launcher();
    let window_helper = default_window_helper();
    let hotkey_listener = default_hotkey_listener();
    let tray_icon = default_tray_icon();

    let app_provider = Arc::new(AppProvider::new(
        initial_apps,
        initial_usage,
        Arc::clone(&db),
        launcher,
        icons_cache_dir.clone(),
    ));
    let icon_cache = Arc::new(IconCacheManager::new(
        icons_cache_dir,
        icon_extractor,
        Arc::clone(&db),
        Arc::clone(&app_provider),
    ));
    let ui_manager = Arc::new(UiManager::new(window_helper));

    let providers: Arc<Vec<Arc<dyn Provider>>> =
        Arc::new(vec![Arc::clone(&app_provider) as Arc<dyn Provider>]);
    let ipc_server = Arc::new(IpcServer::new(
        providers,
        Arc::clone(&ui_manager),
        config.max_results,
    ));

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let scan_in_progress = Arc::new(AtomicBool::new(false));

    // 4. FileWatcher によるスタートメニュー等の差分監視（デバウンス＋多重実行防止付き）
    let (rescan_tx, mut rescan_rx) = mpsc::channel::<()>(1);
    let watch_dirs = scanner.watch_dirs(&config.extra_scan_dirs);
    let _file_watcher = match FileWatcher::start_watching(
        &watch_dirs,
        Box::new(move || {
            let _ = rescan_tx.try_send(());
        }),
    ) {
        Ok(watcher) => {
            tracing::info!(
                watch_dirs = watch_dirs.len(),
                "started filesystem watcher for application directories"
            );
            Some(watcher)
        }
        Err(err) => {
            tracing::warn!(error = %err, "failed to start FileWatcher; continuing without live watch");
            None
        }
    };

    // 5. バックグラウンドで初回スキャンを実行し、完了後に起動直後の監視ノイズを破棄してから監視ループへ移行
    let rescan_task = {
        let scanner = Arc::clone(&scanner);
        let db = Arc::clone(&db);
        let app_provider = Arc::clone(&app_provider);
        let icon_cache = Arc::clone(&icon_cache);
        let config_clone = config.clone();
        let scan_in_progress = Arc::clone(&scan_in_progress);
        let mut shutdown_rx = shutdown_rx.clone();
        tokio::spawn(async move {
            if !*shutdown_rx.borrow() {
                rescan_and_sync(
                    &scanner,
                    &db,
                    &app_provider,
                    &icon_cache,
                    &config_clone,
                    &scan_in_progress,
                    &mut shutdown_rx,
                )
                .await;
            }

            // 起動直後・初回スキャン中に溜まった監視イベントは重複実行の原因になるため破棄
            while rescan_rx.try_recv().is_ok() {}

            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    event = rescan_rx.recv() => {
                        if event.is_none() {
                            break;
                        }

                        // トレーリングデバウンス: 連続するファイル変更イベントが落ち着くまで待機
                        let now = tokio::time::Instant::now();
                        let max_deadline = now + MAX_RESCAN_DEBOUNCE;
                        let timer = tokio::time::sleep_until(now + RESCAN_DEBOUNCE);
                        tokio::pin!(timer);

                        let mut should_shutdown = false;
                        loop {
                            tokio::select! {
                                _ = shutdown_rx.changed() => {
                                    if *shutdown_rx.borrow() {
                                        should_shutdown = true;
                                        break;
                                    }
                                }
                                next_event = rescan_rx.recv() => {
                                    if next_event.is_none() {
                                        should_shutdown = true;
                                        break;
                                    }
                                    let next_deadline =
                                        (tokio::time::Instant::now() + RESCAN_DEBOUNCE)
                                            .min(max_deadline);
                                    timer.as_mut().reset(next_deadline);
                                }
                                _ = &mut timer => {
                                    break;
                                }
                            }
                        }

                        if should_shutdown || *shutdown_rx.borrow() {
                            break;
                        }
                        while rescan_rx.try_recv().is_ok() {}

                        tracing::info!("filesystem change detected; rescanning applications");
                        rescan_and_sync(
                            &scanner,
                            &db,
                            &app_provider,
                            &icon_cache,
                            &config_clone,
                            &scan_in_progress,
                            &mut shutdown_rx,
                        )
                        .await;
                        // スキャン＆アイコン抽出中に発生したイベントを整理
                        while rescan_rx.try_recv().is_ok() {}
                    }
                }
            }
        })
    };

    // 6. HotkeyListener によるグローバルホットキー待機
    let (hotkey_tx, mut hotkey_rx) = mpsc::channel::<()>(8);
    let hotkey_spec = match HotkeySpec::parse(&config.hotkey) {
        Ok(spec) => spec,
        Err(err) => {
            tracing::warn!(
                configured = %config.hotkey,
                error = %err,
                "invalid hotkey in config; falling back to Alt+Space"
            );
            HotkeySpec::parse("Alt+Space").expect("default hotkey must be valid")
        }
    };

    let hotkey_handle: Option<Box<dyn HotkeyHandle>> = match hotkey_listener.listen(
        hotkey_spec,
        Box::new(move || {
            let _ = hotkey_tx.try_send(());
        }),
    ) {
        Ok(handle) => {
            tracing::info!(hotkey = %config.hotkey, "global hotkey registered");
            Some(handle)
        }
        Err(err) => {
            tracing::warn!(
                hotkey = %config.hotkey,
                error = %err,
                "failed to register global hotkey; continuing with IPC server only"
            );
            None
        }
    };

    let hotkey_task = {
        let ui_manager = Arc::clone(&ui_manager);
        let mut shutdown_rx = shutdown_rx.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    triggered = hotkey_rx.recv() => {
                        if triggered.is_none() {
                            break;
                        }
                        ui_manager.handle_hotkey().await;
                    }
                }
            }
        })
    };

    // 7. システムトレイアイコン登録とイベント処理
    let (tray_tx, mut tray_rx) = mpsc::channel::<TrayAction>(8);
    let tray_tooltip = format!("Kasumi ({})", config.hotkey);
    let tray_handle: Option<Box<dyn TrayHandle>> = match tray_icon.start(
        &tray_tooltip,
        Box::new(move |action| {
            let _ = tray_tx.try_send(action);
        }),
    ) {
        Ok(handle) => {
            tracing::info!("system tray icon registered");
            Some(handle)
        }
        Err(err) => {
            tracing::warn!(
                error = %err,
                "failed to register system tray icon; continuing without tray"
            );
            None
        }
    };

    let tray_task = {
        let ui_manager = Arc::clone(&ui_manager);
        let config_file_path = resolved_config_path.clone();
        let shutdown_tx = shutdown_tx.clone();
        let mut shutdown_rx = shutdown_rx.clone();
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    action = tray_rx.recv() => {
                        let Some(action) = action else {
                            break;
                        };
                        match action {
                            TrayAction::OpenLauncher => {
                                ui_manager.handle_hotkey().await;
                            }
                            TrayAction::OpenConfig => {
                                open_config_file(&config_file_path);
                            }
                            TrayAction::Exit => {
                                tracing::info!("received Exit from system tray; shutting down kasumi daemon");
                                let _ = shutdown_tx.send(true);
                                break;
                            }
                        }
                    }
                }
            }
        })
    };

    // 8. IPC サーバー起動と Ctrl+C / トレイ終了によるクリーンシャットダウン待機
    let mut ipc_task = {
        let ipc_server = Arc::clone(&ipc_server);
        let shutdown_rx = shutdown_rx.clone();
        tokio::spawn(async move { ipc_server.run(shutdown_rx).await })
    };

    tracing::info!("kasumi daemon is running (press Ctrl+C to stop)");

    let mut ipc_error: Option<std::io::Error> = None;

    tokio::select! {
        ctrl_c = tokio::signal::ctrl_c() => {
            match ctrl_c {
                Ok(()) => tracing::info!("received Ctrl+C; shutting down kasumi daemon"),
                Err(err) => tracing::warn!(error = %err, "failed to listen for Ctrl+C"),
            }
            let _ = shutdown_tx.send(true);
            match ipc_task.await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => tracing::warn!(error = %err, "IPC server returned error during shutdown"),
                Err(join_err) => tracing::warn!(error = %join_err, "IPC server task panicked during shutdown"),
            }
        }
        ipc_res = &mut ipc_task => {
            let _ = shutdown_tx.send(true);
            match ipc_res {
                Ok(Ok(())) => tracing::info!("IPC server exited"),
                Ok(Err(err)) => {
                    tracing::error!(error = %err, "IPC server terminated with error");
                    ipc_error = Some(err);
                }
                Err(join_err) => {
                    tracing::error!(error = %join_err, "IPC server task panicked");
                }
            }
        }
    }

    // クリーンシャットダウン手順
    if let Some(handle) = hotkey_handle {
        handle.stop();
    }
    if let Some(handle) = tray_handle {
        handle.stop();
    }
    drop(_file_watcher);
    ui_manager.shutdown().await;

    let _ = rescan_task.await;
    let _ = hotkey_task.await;
    let _ = tray_task.await;

    if let Some(err) = ipc_error {
        return Err(Box::new(err));
    }

    tracing::info!("kasumi daemon shut down cleanly");
    Ok(())
}

async fn rescan_and_sync(
    scanner: &Arc<dyn AppScanner>,
    db: &Arc<Mutex<Database>>,
    app_provider: &Arc<AppProvider>,
    icon_cache: &Arc<IconCacheManager>,
    config: &Config,
    scan_in_progress: &AtomicBool,
    shutdown_rx: &mut watch::Receiver<bool>,
) {
    if scan_in_progress
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        tracing::debug!("application scan already in progress; skipping duplicate trigger");
        return;
    }
    let _scan_guard = FlagGuard(scan_in_progress);

    let scanner = Arc::clone(scanner);
    let db = Arc::clone(db);
    let extra_dirs = config.extra_scan_dirs.clone();
    let excluded_apps = config.excluded_apps.clone();

    let scan_result = tokio::task::spawn_blocking(move || {
        let mut apps = scanner.scan_apps(&extra_dirs)?;
        apps.retain(|app| {
            !should_exclude_entry(&app.name, app.exec_path.as_deref(), &excluded_apps)
        });

        let reloaded_apps = {
            let mut guard = db.lock().unwrap_or_else(|e| e.into_inner());
            if let Err(err) = guard.replace_apps(&apps) {
                tracing::warn!(error = %err, "failed to persist scanned apps to SQLite");
                apps
            } else {
                guard.list_apps().unwrap_or(apps)
            }
        };

        Ok::<_, kasumi_platform::PlatformError>(reloaded_apps)
    })
    .await;

    let reloaded_apps = match scan_result {
        Ok(Ok(apps)) => apps,
        Ok(Err(err)) => {
            tracing::warn!(error = %err, "application scan failed");
            return;
        }
        Err(join_err) => {
            tracing::warn!(error = %join_err, "application scan task panicked");
            return;
        }
    };

    tracing::info!(app_count = reloaded_apps.len(), "application index updated");
    app_provider.reload_apps(reloaded_apps);

    if *shutdown_rx.borrow() {
        return;
    }

    // `reload_apps` で既存 `icon_hash` を引き継いだ最新スナップショットを渡し、
    // アイコン抽出完了まで多重スキャンを抑止する（シャットダウン時は即座に離脱）
    let mut sync_handle = icon_cache.spawn_sync(app_provider.apps_snapshot());
    tokio::select! {
        _ = shutdown_rx.changed() => {}
        res = &mut sync_handle => {
            if let Err(join_err) = res {
                tracing::warn!(error = %join_err, "icon cache sync task panicked");
            }
        }
    }
}

fn open_config_file(path: &std::path::Path) {
    #[cfg(windows)]
    let result = std::process::Command::new("explorer.exe").arg(path).spawn();
    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open").arg(path).spawn();
    #[cfg(not(any(windows, target_os = "macos")))]
    let result = std::process::Command::new("xdg-open").arg(path).spawn();

    if let Err(err) = result {
        tracing::warn!(path = %path.display(), error = %err, "failed to open config file");
    }
}
