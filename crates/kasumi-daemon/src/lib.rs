//! Kasumi 常駐デーモン本体（`kasumi-daemon`）。

pub mod path_provider;
pub use path_provider::PathProvider;

pub mod icon_cache;
pub mod ipc_server;
pub mod provider;
pub mod ui_manager;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use kasumi_core::config::{
    config_path as default_config_path, db_path, icons_dir, load_config, load_config_lenient,
    matches_exclusion_rule, save_default_config_if_missing_with_autostart, Config,
};
use kasumi_core::db::Database;
use kasumi_core::error::CoreError;
use kasumi_core::ipc::{ipc_endpoint, read_frame, write_frame, DaemonToUi, UiToDaemon};
use kasumi_core::model::Provider;
use kasumi_core::updater::{is_newer_version, ReleaseInfo};
use kasumi_platform::{
    default_autostart_manager, default_hotkey_listener, default_icon_extractor, default_launcher,
    default_scanner, default_tray_icon, default_updater, default_window_helper,
    should_exclude_entry, AppLauncher, AppScanner, AutostartManager, FileWatcher, HotkeyHandle,
    HotkeyListener, HotkeySpec, PlatformError, TrayAction, TrayHandle, TrayMenuState, Updater,
};
use tokio::sync::{mpsc, watch};

use crate::icon_cache::IconCacheManager;
use crate::ipc_server::IpcServer;
pub use crate::ipc_server::{DaemonControlRequest, DaemonStatusInfo, ReloadOutcome};
use crate::provider::{AppProvider, CalcProvider, SystemCommand, SystemProvider, WebProvider};
use crate::ui_manager::{spawn_settings_process, UiManager};

const RESCAN_DEBOUNCE: Duration = Duration::from_millis(750);
const MAX_RESCAN_DEBOUNCE: Duration = Duration::from_secs(3);
const CONFIG_WATCH_DEBOUNCE: Duration = Duration::from_millis(300);
const INITIAL_UPDATE_CHECK_DELAY: Duration = Duration::from_secs(15);
const PERIODIC_UPDATE_CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// デーモン起動時のオプション。
#[derive(Clone, Debug, Default)]
pub struct DaemonOptions {
    pub config_path: Option<PathBuf>,
    pub show_on_startup: bool,
}

/// 既定の IPC エンドポイントへ CLI ワンショットコマンドを送信し、`Pong` 応答を待機する。
pub async fn send_cli_command(cmd: UiToDaemon) -> Result<(), CoreError> {
    let endpoint = ipc_endpoint();
    send_cli_command_to_endpoint(&endpoint, cmd).await
}

/// 指定した IPC エンドポイントへ CLI ワンショットコマンドを送信し、2 秒タイムアウトで `Pong` を待機する。
pub async fn send_cli_command_to_endpoint(endpoint: &str, cmd: UiToDaemon) -> Result<(), CoreError> {
    #[cfg(windows)]
    let mut stream = {
        use tokio::net::windows::named_pipe::ClientOptions;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        loop {
            match ClientOptions::new().open(endpoint) {
                Ok(client) => break client,
                Err(err)
                    if err.raw_os_error() == Some(231)
                        && tokio::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(err) => return Err(CoreError::Io(err)),
            }
        }
    };

    #[cfg(unix)]
    let mut stream = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::net::UnixStream::connect(endpoint),
    )
    .await
    .map_err(|_| CoreError::Other("IPC 接続がタイムアウトしました".to_string()))??;

    write_frame(&mut stream, &cmd).await?;
    let resp = tokio::time::timeout(
        Duration::from_secs(2),
        read_frame::<_, DaemonToUi>(&mut stream),
    )
    .await
    .map_err(|_| CoreError::Other("デーモンからの応答がタイムアウトしました".to_string()))??;

    match resp {
        Some(DaemonToUi::Pong) => Ok(()),
        Some(other) => Err(CoreError::Other(format!(
            "予期しないデーモン応答を受信しました: {other:?}"
        ))),
        None => Err(CoreError::Other(
            "デーモンとの接続が応答前に閉じられました".to_string(),
        )),
    }
}

/// 常駐デーモンをサイレント起動（`show_on_startup: false`）で開始する。
pub async fn run_daemon(
    config_path: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    run_daemon_with_options(DaemonOptions {
        config_path,
        show_on_startup: false,
    })
    .await
}

struct SharedDaemonState {
    config: Config,
    last_config_raw: Option<String>,
    hotkey_handle: Option<Box<dyn HotkeyHandle>>,
    hotkey_label: String,
    hotkey_conflict: bool,
    autostart_enabled: bool,
    is_scanning: bool,
    available_update: Option<String>,
    last_notified_update_version: Option<String>,
    tray_handle: Option<Box<dyn TrayHandle>>,
    app_watcher: Option<FileWatcher>,
}

impl SharedDaemonState {
    fn sync_tray(&self) {
        if let Some(tray) = self.tray_handle.as_ref() {
            tray.update_state(TrayMenuState {
                hotkey_label: self.hotkey_label.clone(),
                hotkey_conflict: self.hotkey_conflict,
                autostart_enabled: self.autostart_enabled,
                is_scanning: self.is_scanning,
                version: env!("CARGO_PKG_VERSION").to_string(),
                available_update: self.available_update.clone(),
            });
        }
    }
}

fn notify_tray(state: &Mutex<SharedDaemonState>, title: &str, body: &str, is_warning: bool) {
    let guard = state.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(tray) = guard.tray_handle.as_ref() {
        tray.notify(title, body, is_warning);
    }
}

struct ScanStateGuard<'a> {
    flag: &'a AtomicBool,
    shared: &'a Mutex<SharedDaemonState>,
}

impl Drop for ScanStateGuard<'_> {
    fn drop(&mut self) {
        self.flag.store(false, Ordering::Release);
        let mut guard = self.shared.lock().unwrap_or_else(|e| e.into_inner());
        guard.is_scanning = false;
        guard.sync_tray();
    }
}

fn normalized_hotkey_label(raw_hotkey: &str) -> String {
    HotkeySpec::parse(raw_hotkey)
        .unwrap_or_else(|_| {
            HotkeySpec::parse("Alt+Space").expect("default hotkey must be valid")
        })
        .display_label()
}

fn register_hotkey(
    listener: &Arc<dyn HotkeyListener>,
    raw_hotkey: &str,
    hotkey_tx: mpsc::Sender<()>,
) -> (Option<Box<dyn HotkeyHandle>>, String, bool) {
    let spec = match HotkeySpec::parse(raw_hotkey) {
        Ok(s) => s,
        Err(err) => {
            tracing::warn!(configured = %raw_hotkey, error = %err, "invalid hotkey; using Alt+Space");
            HotkeySpec::parse("Alt+Space").expect("default hotkey must be valid")
        }
    };
    let label = spec.display_label();

    match listener.listen(
        spec,
        Box::new(move || {
            let _ = hotkey_tx.try_send(());
        }),
    ) {
        Ok(handle) => {
            tracing::info!(hotkey = %label, "global hotkey registered");
            (Some(handle), label, false)
        }
        Err(PlatformError::Unsupported(err)) => {
            tracing::warn!(hotkey = %label, error = %err, "global hotkey unsupported on platform");
            (None, label, false)
        }
        Err(err) => {
            tracing::warn!(hotkey = %label, error = %err, "failed to register global hotkey");
            (None, label, true)
        }
    }
}

fn start_app_watcher(
    scanner: &Arc<dyn AppScanner>,
    extra_dirs: &[PathBuf],
    rescan_tx: mpsc::Sender<()>,
) -> Option<FileWatcher> {
    let watch_dirs = scanner.watch_dirs(extra_dirs);
    match FileWatcher::start_watching(
        &watch_dirs,
        Box::new(move || {
            let _ = rescan_tx.try_send(());
        }),
    ) {
        Ok(w) => {
            tracing::info!(watch_dirs = watch_dirs.len(), "started app directory watcher");
            Some(w)
        }
        Err(err) => {
            tracing::warn!(error = %err, "failed to start app FileWatcher");
            None
        }
    }
}

/// オプション付きで常駐デーモンを起動し、終了要求まで稼働させる。
pub async fn run_daemon_with_options(
    options: DaemonOptions,
) -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let autostart_manager = default_autostart_manager();
    let current_autostart = autostart_manager.is_enabled().unwrap_or(false);

    let resolved_config_path = options.config_path.clone().unwrap_or_else(default_config_path);
    let is_first_run = match save_default_config_if_missing_with_autostart(
        &resolved_config_path,
        current_autostart,
    ) {
        Ok(created) => created,
        Err(err) => {
            tracing::warn!(error = %err, "failed to create default config.toml");
            false
        }
    };

    let (config, config_warning) = load_config_lenient(Some(&resolved_config_path));
    let initial_config_raw = std::fs::read_to_string(&resolved_config_path).ok();

    let mut autostart_enabled = current_autostart;
    if !is_first_run && config_warning.is_none() && config.autostart != current_autostart {
        let res = if config.autostart {
            std::env::current_exe()
                .map_err(PlatformError::Io)
                .and_then(|exe| autostart_manager.enable(&exe))
        } else {
            autostart_manager.disable()
        };
        match res {
            Ok(()) => {
                autostart_enabled = config.autostart;
                tracing::info!(autostart = autostart_enabled, "synced OS autostart from config");
            }
            Err(err) => tracing::warn!(error = %err, "failed to sync OS autostart state"),
        }
    }

    let sqlite_path = db_path();
    let db = Arc::new(Mutex::new(Database::open(&sqlite_path)?));
    let (initial_apps, initial_usage, initial_affinity) = {
        let mut guard = db.lock().unwrap_or_else(|e| e.into_inner());
        (
            guard.list_apps()?,
            { let now_gc = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0); let _ = guard.prune_stale_records(now_gc, 90 * 86_400); guard.load_all_usage()? },
            guard.load_all_query_affinity()?,
        )
    };
    tracing::info!(
        db_path = %sqlite_path.display(),
        cached_apps = initial_apps.len(),
        usage_records = initial_usage.len(),
        affinity_queries = initial_affinity.len(),
        "loaded initial state from SQLite"
    );

    let icons_cache_dir = icons_dir();
    let scanner = default_scanner();
    let icon_extractor = default_icon_extractor();
    let launcher = default_launcher();
    let window_helper = default_window_helper();
    let hotkey_listener = default_hotkey_listener();
    let tray_icon = default_tray_icon();
    let updater = default_updater();

    let (rescan_tx, mut rescan_rx) = mpsc::channel::<()>(1);
    let (sys_cmd_tx, mut sys_cmd_rx) = mpsc::channel::<SystemCommand>(16);
    let web_fallback_flag = Arc::new(AtomicBool::new(config.web_fallback));
    let check_updates_enabled = Arc::new(AtomicBool::new(config.check_updates));
    let available_update: Arc<RwLock<Option<ReleaseInfo>>> = Arc::new(RwLock::new(None));
    let update_in_progress = Arc::new(AtomicBool::new(false));

    let app_provider = Arc::new(AppProvider::new(
        initial_apps,
        initial_usage,
        Arc::clone(&db),
        Arc::clone(&launcher),
        icons_cache_dir.clone(),
    ));
    app_provider.set_query_affinity(initial_affinity);
    app_provider.update_search_config(&config);
    app_provider.set_rescan_sender(rescan_tx.clone());

    let calc_provider = Arc::new(CalcProvider::new(Arc::clone(&launcher)));
    let path_provider = Arc::new(PathProvider::new(Arc::clone(&launcher)));
    let web_provider = Arc::new(WebProvider::new(
        Arc::clone(&launcher),
        Arc::clone(&web_fallback_flag),
    ));
    web_provider.update_web_settings(config.web_engines.clone(), config.default_web_url.clone());
    let system_provider = Arc::new(SystemProvider::with_available_update(
        sys_cmd_tx.clone(),
        Arc::clone(&launcher),
        Arc::clone(&available_update),
    ));

    let icon_cache = Arc::new(IconCacheManager::new(
        icons_cache_dir,
        icon_extractor,
        Arc::clone(&db),
        Arc::clone(&app_provider),
    ));
    let ui_manager = Arc::new(UiManager::with_config(
        window_helper,
        options.config_path.clone(),
        &config,
    ));

    let providers: Arc<Vec<Arc<dyn Provider>>> = Arc::new(vec![
        Arc::clone(&app_provider) as Arc<dyn Provider>,
        path_provider as Arc<dyn Provider>,
        calc_provider as Arc<dyn Provider>,
        Arc::clone(&web_provider) as Arc<dyn Provider>,
        system_provider as Arc<dyn Provider>,
    ]);
    let (control_tx, mut control_rx) = mpsc::channel::<DaemonControlRequest>(16);
    let ipc_server = Arc::new(
        IpcServer::new(providers, Arc::clone(&ui_manager), config.max_results)
            .with_control_tx(control_tx),
    );

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let scan_in_progress = Arc::new(AtomicBool::new(false));

    let (hotkey_tx, mut hotkey_rx) = mpsc::channel::<()>(8);
    let (hotkey_handle, hotkey_label, hotkey_conflict) =
        register_hotkey(&hotkey_listener, &config.hotkey, hotkey_tx.clone());

    let app_watcher = start_app_watcher(&scanner, &config.expanded_extra_scan_dirs(), rescan_tx.clone());

    let (cfg_watch_tx, mut cfg_watch_rx) = mpsc::channel::<()>(1);
    let _config_watcher = resolved_config_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .and_then(|dir| {
            let _ = std::fs::create_dir_all(dir);
            match FileWatcher::start_watching(
                &[dir.to_path_buf()],
                Box::new(move || {
                    let _ = cfg_watch_tx.try_send(());
                }),
            ) {
                Ok(w) => Some(w),
                Err(err) => {
                    tracing::warn!(error = %err, "failed to start config FileWatcher");
                    None
                }
            }
        });

    let (tray_tx, mut tray_rx) = mpsc::channel::<TrayAction>(8);
    let tray_tooltip = format!("Kasumi ({hotkey_label})");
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
            tracing::warn!(error = %err, "failed to register system tray icon");
            None
        }
    };

    let shared_state = Arc::new(Mutex::new(SharedDaemonState {
        config,
        last_config_raw: initial_config_raw,
        hotkey_handle,
        hotkey_label: hotkey_label.clone(),
        hotkey_conflict,
        autostart_enabled,
        is_scanning: false,
        available_update: None,
        last_notified_update_version: None,
        tray_handle,
        app_watcher,
    }));
    shared_state.lock().unwrap_or_else(|e| e.into_inner()).sync_tray();

    if let Some(warn_msg) = config_warning {
        notify_tray(&shared_state, "Kasumi 設定の警告", &warn_msg, true);
    }
    if hotkey_conflict {
        notify_tray(
            &shared_state,
            "Kasumi ホットキー競合",
            &format!("{hotkey_label} は他のアプリで使用中です。クリックして設定画面を開けます。"),
            true,
        );
    } else if is_first_run && !options.show_on_startup {
        notify_tray(
            &shared_state,
            "Kasumi が起動しました",
            &format!("{hotkey_label} でいつでもランチャーを呼び出せます。"),
            false,
        );
    }

    let mut ipc_task = {
        let ipc_server = Arc::clone(&ipc_server);
        let shutdown_rx = shutdown_rx.clone();
        tokio::spawn(async move { ipc_server.run(shutdown_rx).await })
    };

    if options.show_on_startup {
        ui_manager.show_launcher().await;
    }

    let rescan_task = {
        let scanner = Arc::clone(&scanner);
        let db = Arc::clone(&db);
        let app_provider = Arc::clone(&app_provider);
        let icon_cache = Arc::clone(&icon_cache);
        let ui_mgr = Arc::clone(&ui_manager);
        let shared = Arc::clone(&shared_state);
        let scan_in_progress = Arc::clone(&scan_in_progress);
        let show_on_startup = options.show_on_startup;
        let mut shutdown_rx = shutdown_rx.clone();
        tokio::spawn(async move {
            if !*shutdown_rx.borrow() {
                rescan_and_sync(
                    &scanner,
                    &db,
                    &app_provider,
                    &icon_cache,
                    &shared,
                    &scan_in_progress,
                    &mut shutdown_rx,
                )
                .await;
            }

            if !*shutdown_rx.borrow() && !show_on_startup {
                ui_mgr.prewarm_hidden().await;
            }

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
                                _ = &mut timer => break,
                            }
                        }

                        if should_shutdown || *shutdown_rx.borrow() {
                            break;
                        }
                        while rescan_rx.try_recv().is_ok() {}

                        tracing::info!("rescanning applications");
                        rescan_and_sync(
                            &scanner,
                            &db,
                            &app_provider,
                            &icon_cache,
                            &shared,
                            &scan_in_progress,
                            &mut shutdown_rx,
                        )
                        .await;
                    }
                }
            }
        })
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

    let update_check_task = {
        let updater = Arc::clone(&updater);
        let check_updates_enabled = Arc::clone(&check_updates_enabled);
        let available_update = Arc::clone(&available_update);
        let shared = Arc::clone(&shared_state);
        let mut shutdown_rx = shutdown_rx.clone();
        tokio::spawn(async move {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        return;
                    }
                }
                () = tokio::time::sleep(INITIAL_UPDATE_CHECK_DELAY) => {}
            }

            loop {
                if *shutdown_rx.borrow() {
                    break;
                }
                if check_updates_enabled.load(Ordering::Relaxed) {
                    perform_background_update_check(
                        &updater,
                        env!("CARGO_PKG_VERSION"),
                        &available_update,
                        &shared,
                    )
                    .await;
                }

                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    () = tokio::time::sleep(PERIODIC_UPDATE_CHECK_INTERVAL) => {}
                }
            }
        })
    };

    let control_task = {
        let ctx = ControlContext {
            config_path: resolved_config_path.clone(),
            config_path_arg: options.config_path.clone(),
            shared: Arc::clone(&shared_state),
            ui_manager: Arc::clone(&ui_manager),
            ipc_server: Arc::clone(&ipc_server),
            app_provider: Arc::clone(&app_provider),
            web_provider: Arc::clone(&web_provider),
            web_fallback_flag: Arc::clone(&web_fallback_flag),
            check_updates_enabled: Arc::clone(&check_updates_enabled),
            available_update: Arc::clone(&available_update),
            update_in_progress: Arc::clone(&update_in_progress),
            updater: Arc::clone(&updater),
            scanner: Arc::clone(&scanner),
            launcher: Arc::clone(&launcher),
            hotkey_listener: Arc::clone(&hotkey_listener),
            autostart_manager: Arc::clone(&autostart_manager),
            hotkey_tx: hotkey_tx.clone(),
            rescan_tx: rescan_tx.clone(),
            shutdown_tx: shutdown_tx.clone(),
        };
        let mut shutdown_rx = shutdown_rx.clone();
        tokio::spawn(async move {
            let mut cfg_debounce: Option<tokio::time::Instant> = None;
            loop {
                let sleep_fut = async {
                    if let Some(deadline) = cfg_debounce {
                        tokio::time::sleep_until(deadline).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                };

                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    Some(action) = tray_rx.recv() => {
                        if handle_tray_action(&ctx, action).await {
                            break;
                        }
                    }
                    Some(req) = control_rx.recv() => {
                        match req {
                            DaemonControlRequest::ReloadConfig { reply } => {
                                let outcome = reload_config_if_changed(&ctx, false).await;
                                let _ = reply.send(outcome);
                            }
                            DaemonControlRequest::GetDaemonStatus { reply } => {
                                let status = {
                                    let guard = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
                                    DaemonStatusInfo {
                                        hotkey_label: guard.hotkey_label.clone(),
                                        hotkey_conflict: guard.hotkey_conflict,
                                        autostart_enabled: guard.autostart_enabled,
                                        is_scanning: guard.is_scanning,
                                    }
                                };
                                let _ = reply.send(status);
                            }
                            DaemonControlRequest::RebuildIndex => {
                                let _ = ctx.rescan_tx.try_send(());
                            }
                            DaemonControlRequest::OpenSettings => {
                                handle_tray_action(&ctx, TrayAction::OpenSettings).await;
                            }
                        }
                    }
                    Some(sys_cmd) = sys_cmd_rx.recv() => {
                        match sys_cmd {
                            SystemCommand::CheckUpdate => {
                                spawn_manual_update_check(&ctx);
                            }
                            SystemCommand::ApplyUpdate => {
                                spawn_apply_update(&ctx);
                            }
                            other => {
                                let mapped = match other {
                                    SystemCommand::OpenSettings => TrayAction::OpenSettings,
                                    SystemCommand::OpenConfig => TrayAction::OpenConfig,
                                    SystemCommand::ReloadConfig => TrayAction::ReloadConfig,
                                    SystemCommand::RebuildIndex => TrayAction::RebuildIndex,
                                    SystemCommand::ToggleAutostart => TrayAction::ToggleAutostart,
                                    SystemCommand::Quit => TrayAction::Exit,
                                    SystemCommand::CheckUpdate | SystemCommand::ApplyUpdate => unreachable!(),
                                };
                                if handle_tray_action(&ctx, mapped).await {
                                    break;
                                }
                            }
                        }
                    }
                    Some(()) = cfg_watch_rx.recv() => {
                        cfg_debounce = Some(tokio::time::Instant::now() + CONFIG_WATCH_DEBOUNCE);
                    }
                    () = sleep_fut => {
                        cfg_debounce = None;
                        let _ = reload_config_if_changed(&ctx, true).await;
                    }
                }
            }
        })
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
            if let Ok(Err(err)) = ipc_task.await {
                tracing::warn!(error = %err, "IPC server returned error during shutdown");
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
                Err(join_err) => tracing::error!(error = %join_err, "IPC server task panicked"),
            }
        }
    }

    drop(_config_watcher);
    {
        let mut guard = shared_state.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(h) = guard.hotkey_handle.take() {
            h.stop();
        }
        if let Some(t) = guard.tray_handle.take() {
            t.stop();
        }
        guard.app_watcher = None;
    }
    ui_manager.shutdown().await;

    let _ = rescan_task.await;
    let _ = hotkey_task.await;
    let _ = update_check_task.await;
    let _ = control_task.await;

    if let Some(err) = ipc_error {
        return Err(Box::new(err));
    }

    tracing::info!("kasumi daemon shut down cleanly");
    Ok(())
}

struct ControlContext {
    config_path: PathBuf,
    config_path_arg: Option<PathBuf>,
    shared: Arc<Mutex<SharedDaemonState>>,
    ui_manager: Arc<UiManager>,
    ipc_server: Arc<IpcServer>,
    app_provider: Arc<AppProvider>,
    web_provider: Arc<WebProvider>,
    web_fallback_flag: Arc<AtomicBool>,
    check_updates_enabled: Arc<AtomicBool>,
    available_update: Arc<RwLock<Option<ReleaseInfo>>>,
    update_in_progress: Arc<AtomicBool>,
    updater: Arc<dyn Updater>,
    scanner: Arc<dyn AppScanner>,
    launcher: Arc<dyn AppLauncher>,
    hotkey_listener: Arc<dyn HotkeyListener>,
    autostart_manager: Arc<dyn AutostartManager>,
    hotkey_tx: mpsc::Sender<()>,
    rescan_tx: mpsc::Sender<()>,
    shutdown_tx: watch::Sender<bool>,
}

async fn handle_tray_action(ctx: &ControlContext, action: TrayAction) -> bool {
    match action {
        TrayAction::OpenLauncher => {
            ctx.ui_manager.show_launcher().await;
            false
        }
        TrayAction::OpenSettings => {
            if let Err(err) = spawn_settings_process(ctx.config_path_arg.as_deref()) {
                tracing::warn!(error = %err, "failed to spawn settings GUI process");
                notify_tray(&ctx.shared, "Kasumi 設定ウィンドウ", &err, true);
            }
            false
        }
        TrayAction::RebuildIndex => {
            let _ = ctx.rescan_tx.try_send(());
            false
        }
        TrayAction::OpenConfig => {
            let autostart = ctx
                .shared
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .autostart_enabled;
            let _ = save_default_config_if_missing_with_autostart(&ctx.config_path, autostart);
            if let Err(err) = ctx.launcher.open_text_file(&ctx.config_path) {
                tracing::warn!(path = %ctx.config_path.display(), error = %err, "failed to open config");
                notify_tray(
                    &ctx.shared,
                    "Kasumi 設定ファイル",
                    &format!("設定ファイルを開けませんでした: {err}"),
                    true,
                );
            }
            false
        }
        TrayAction::ReloadConfig => {
            let _ = reload_config_if_changed(ctx, false).await;
            false
        }
        TrayAction::ToggleAutostart => {
            toggle_autostart(ctx);
            false
        }
        TrayAction::CheckOrApplyUpdate => {
            let has_update = ctx
                .available_update
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .is_some();
            if has_update {
                spawn_apply_update(ctx);
            } else {
                spawn_manual_update_check(ctx);
            }
            false
        }
        TrayAction::Exit => {
            tracing::info!("received Exit; shutting down kasumi daemon");
            let _ = ctx.shutdown_tx.send(true);
            true
        }
    }
}

fn toggle_autostart(ctx: &ControlContext) {
    let (current, mut next_config) = {
        let guard = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        (guard.autostart_enabled, guard.config.clone())
    };
    let target = !current;
    next_config.autostart = target;

    let res = if target {
        std::env::current_exe()
            .map_err(PlatformError::Io)
            .and_then(|exe| ctx.autostart_manager.enable(&exe))
    } else {
        ctx.autostart_manager.disable()
    };

    match res {
        Ok(()) => {
            let updated_raw = update_autostart_in_file(&ctx.config_path, &next_config);
            let mut guard = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
            guard.autostart_enabled = target;
            guard.config.autostart = target;
            if let Some(raw) = updated_raw {
                guard.last_config_raw = Some(raw);
            }
            guard.sync_tray();
            tracing::info!(autostart = target, "toggled OS autostart");
        }
        Err(err) => {
            tracing::warn!(error = %err, "failed to toggle OS autostart");
            notify_tray(
                &ctx.shared,
                "Kasumi 自動起動設定エラー",
                &format!("自動起動の切り替えに失敗しました: {err}"),
                true,
            );
        }
    }
}

fn update_autostart_in_file(path: &Path, config: &Config) -> Option<String> {
    let existing = std::fs::read_to_string(path).ok();
    if let Some(ref raw) = existing {
        if !kasumi_core::config::is_valid_toml_document(raw) {
            let mut bak_os = path.as_os_str().to_os_string();
            bak_os.push(".bak");
            let bak_path = PathBuf::from(bak_os);
            if let Err(err) = kasumi_platform::atomic_write_file(&bak_path, raw.as_bytes()) {
                tracing::warn!(
                    path = %bak_path.display(),
                    error = %err,
                    "failed to back up corrupt config.toml before autostart toggle"
                );
                return None;
            }
        }
    }
    let rendered = match kasumi_core::render_updated_config_toml(existing.as_deref(), config) {
        Ok(text) => text,
        Err(err) => {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "failed to render updated config.toml for autostart toggle"
            );
            return None;
        }
    };
    if let Err(err) = kasumi_platform::atomic_write_file(path, rendered.as_bytes()) {
        tracing::warn!(
            path = %path.display(),
            error = %err,
            "failed to atomically write config.toml for autostart toggle"
        );
        return None;
    }
    Some(rendered)
}

async fn reload_config_if_changed(ctx: &ControlContext, from_watcher: bool) -> ReloadOutcome {
    let raw_content = std::fs::read_to_string(&ctx.config_path).ok();
    if from_watcher {
        let Some(ref raw) = raw_content else {
            let guard = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
            return ReloadOutcome {
                ok: true,
                hotkey_label: guard.hotkey_label.clone(),
                hotkey_conflict: guard.hotkey_conflict,
                autostart_synced: true,
                rescan_triggered: false,
                error: None,
            };
        };
        let (unchanged, label, conflict) = {
            let guard = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
            (
                guard.last_config_raw.as_deref() == Some(raw.as_str()),
                guard.hotkey_label.clone(),
                guard.hotkey_conflict,
            )
        };
        if unchanged {
            return ReloadOutcome {
                ok: true,
                hotkey_label: label,
                hotkey_conflict: conflict,
                autostart_synced: true,
                rescan_triggered: false,
                error: None,
            };
        }
    }

    if let Some(raw) = raw_content {
        ctx.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_config_raw = Some(raw);
    }

    let mut new_config = match load_config(Some(&ctx.config_path)) {
        Ok(cfg) => cfg,
        Err(err) => {
            tracing::warn!(error = %err, "config reload failed; keeping previous valid config");
            let err_msg = err.to_string();
            notify_tray(
                &ctx.shared,
                "Kasumi 設定リロード失敗",
                &format!("config.toml の構文エラーのため直前の設定を維持します: {err_msg}"),
                true,
            );
            let guard = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
            return ReloadOutcome {
                ok: false,
                hotkey_label: guard.hotkey_label.clone(),
                hotkey_conflict: guard.hotkey_conflict,
                autostart_synced: false,
                rescan_triggered: false,
                error: Some(err_msg),
            };
        }
    };

    let (old_config, old_conflict, old_autostart) = {
        let guard = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        (
            guard.config.clone(),
            guard.hotkey_conflict,
            guard.autostart_enabled,
        )
    };

    let hotkey_changed =
        normalized_hotkey_label(&new_config.hotkey) != normalized_hotkey_label(&old_config.hotkey);
    let mut outcome_hotkey_conflict = old_conflict;
    let mut conflict_notify: Option<String> = None;
    if hotkey_changed || old_conflict {
        {
            let mut guard = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(old_h) = guard.hotkey_handle.take() {
                old_h.stop();
            }
        }
        let (handle, label, conflict) =
            register_hotkey(&ctx.hotkey_listener, &new_config.hotkey, ctx.hotkey_tx.clone());
        if conflict && hotkey_changed {
            tracing::warn!(
                attempted = %label,
                rollback_to = %old_config.hotkey,
                "new hotkey conflicted; attempting rollback to previous hotkey"
            );
            let (rb_handle, rb_label, rb_conflict) =
                register_hotkey(&ctx.hotkey_listener, &old_config.hotkey, ctx.hotkey_tx.clone());
            let mut guard = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
            if !rb_conflict {
                guard.hotkey_handle = rb_handle;
                guard.hotkey_label = rb_label.clone();
                guard.hotkey_conflict = false;
                outcome_hotkey_conflict = true;
                new_config.hotkey = old_config.hotkey.clone();
                conflict_notify = Some(format!(
                    "{label} は他のアプリで使用中のため、元の {rb_label} に戻しました。"
                ));
            } else {
                guard.hotkey_handle = None;
                guard.hotkey_label = label.clone();
                guard.hotkey_conflict = true;
                outcome_hotkey_conflict = true;
                conflict_notify = Some(format!(
                    "{label} は他のアプリで使用中です。設定から別のホットキーへ変更できます。"
                ));
            }
        } else {
            if conflict {
                conflict_notify = Some(format!(
                    "{label} は他のアプリで使用中です。設定から別のホットキーへ変更できます。"
                ));
            }
            let mut guard = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
            guard.hotkey_handle = handle;
            guard.hotkey_label = label;
            guard.hotkey_conflict = conflict;
            outcome_hotkey_conflict = conflict;
        }
    }

    let mut next_autostart = old_autostart;
    let mut autostart_synced = true;
    if new_config.autostart != old_autostart {
        let res = if new_config.autostart {
            std::env::current_exe()
                .map_err(PlatformError::Io)
                .and_then(|exe| ctx.autostart_manager.enable(&exe))
        } else {
            ctx.autostart_manager.disable()
        };
        match res {
            Ok(()) => {
                next_autostart = new_config.autostart;
            }
            Err(err) => {
                tracing::warn!(error = %err, "failed to sync OS autostart during config reload");
                autostart_synced = false;
            }
        }
    }

    ctx.app_provider.update_search_config(&new_config);
    ctx.web_provider.update_web_settings(
        new_config.web_engines.clone(),
        new_config.default_web_url.clone(),
    );
    ctx.web_fallback_flag
        .store(new_config.web_fallback, Ordering::Relaxed);
    ctx.check_updates_enabled
        .store(new_config.check_updates, Ordering::Relaxed);
    ctx.ipc_server.set_max_results(new_config.max_results);

    if new_config.ui_idle_timeout_secs != old_config.ui_idle_timeout_secs
        || new_config.ui_trim_after_secs != old_config.ui_trim_after_secs
        || new_config.reset_ime_on_show != old_config.reset_ime_on_show
        || new_config.monitor_policy != old_config.monitor_policy
        || new_config.theme != old_config.theme
    {
        ctx.ui_manager
            .notify_config_updated_full(
                new_config.ui_idle_timeout_secs,
                new_config.ui_trim_after_secs,
                new_config.reset_ime_on_show,
                new_config.monitor_policy,
                new_config.theme,
            )
            .await;
    }

    let dirs_changed = new_config.extra_scan_dirs != old_config.extra_scan_dirs;
    let excl_changed = new_config.excluded_apps != old_config.excluded_apps;
    let new_watcher = if dirs_changed {
        start_app_watcher(&ctx.scanner, &new_config.expanded_extra_scan_dirs(), ctx.rescan_tx.clone())
    } else {
        None
    };

    let final_hotkey_label = {
        let mut guard = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        guard.autostart_enabled = next_autostart;
        if dirs_changed {
            guard.app_watcher = new_watcher;
        }
        guard.config = new_config;
        guard.sync_tray();
        guard.hotkey_label.clone()
    };

    if let Some(msg) = conflict_notify {
        notify_tray(&ctx.shared, "Kasumi ホットキー競合", &msg, true);
    }

    let rescan_triggered = dirs_changed || excl_changed;
    if rescan_triggered {
        let _ = ctx.rescan_tx.try_send(());
    }
    tracing::info!("configuration hot-reloaded");

    ReloadOutcome {
        ok: true,
        hotkey_label: final_hotkey_label,
        hotkey_conflict: outcome_hotkey_conflict,
        autostart_synced,
        rescan_triggered,
        error: None,
    }
}

async fn rescan_and_sync(
    scanner: &Arc<dyn AppScanner>,
    db: &Arc<Mutex<Database>>,
    app_provider: &Arc<AppProvider>,
    icon_cache: &Arc<IconCacheManager>,
    shared: &Arc<Mutex<SharedDaemonState>>,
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

    let (extra_dirs, excluded_apps) = {
        let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
        guard.is_scanning = true;
        guard.sync_tray();
        (guard.config.expanded_extra_scan_dirs(), guard.config.excluded_apps.clone())
    };
    let _scan_guard = ScanStateGuard {
        flag: scan_in_progress,
        shared,
    };

    let scanner = Arc::clone(scanner);
    let db = Arc::clone(db);

    let scan_result = tokio::task::spawn_blocking(move || {
        let mut apps = scanner.scan_apps(&extra_dirs)?;
        apps.retain(|app| {
            !should_exclude_entry(&app.name, app.exec_path.as_deref(), &excluded_apps)
                && !app.shortcut_path.as_deref().is_some_and(|sp| {
                    matches_exclusion_rule(&app.name, Some(sp), &excluded_apps)
                })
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

        Ok::<_, PlatformError>(reloaded_apps)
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

fn spawn_manual_update_check(ctx: &ControlContext) {
    let updater = Arc::clone(&ctx.updater);
    let available_update = Arc::clone(&ctx.available_update);
    let shared = Arc::clone(&ctx.shared);
    tokio::spawn(async move {
        perform_manual_update_check(
            &updater,
            env!("CARGO_PKG_VERSION"),
            &available_update,
            &shared,
        )
        .await;
    });
}

fn spawn_apply_update(ctx: &ControlContext) {
    let maybe_rel = ctx
        .available_update
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let Some(rel) = maybe_rel else {
        spawn_manual_update_check(ctx);
        return;
    };

    let updater = Arc::clone(&ctx.updater);
    let launcher = Arc::clone(&ctx.launcher);
    let update_in_progress = Arc::clone(&ctx.update_in_progress);
    let shared = Arc::clone(&ctx.shared);
    let shutdown_tx = ctx.shutdown_tx.clone();
    tokio::spawn(async move {
        let current_exe_res = std::env::current_exe();
        perform_apply_update(
            &updater,
            &launcher,
            rel,
            current_exe_res,
            &update_in_progress,
            &shared,
            &shutdown_tx,
        )
        .await;
    });
}

async fn perform_background_update_check(
    updater: &Arc<dyn Updater>,
    current_ver: &str,
    available_update: &Arc<RwLock<Option<ReleaseInfo>>>,
    shared: &Arc<Mutex<SharedDaemonState>>,
) {
    let updater = Arc::clone(updater);
    let ver_owned = current_ver.to_string();
    let res = tokio::task::spawn_blocking(move || updater.fetch_latest_release(&ver_owned)).await;

    match res {
        Ok(Ok(rel)) => {
            if is_newer_version(current_ver, &rel.version) {
                *available_update.write().unwrap_or_else(|e| e.into_inner()) = Some(rel.clone());
                let should_notify = {
                    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                    guard.available_update = Some(rel.version.clone());
                    let notify = guard.last_notified_update_version.as_deref()
                        != Some(rel.version.as_str());
                    if notify {
                        guard.last_notified_update_version = Some(rel.version.clone());
                    }
                    guard.sync_tray();
                    notify
                };
                if should_notify {
                    notify_tray(
                        shared,
                        "Kasumi アップデート",
                        &format!(
                            "新しいバージョン v{} が公開されています。トレイメニューまたは > update から更新できます。",
                            rel.version
                        ),
                        false,
                    );
                }
            } else {
                *available_update.write().unwrap_or_else(|e| e.into_inner()) = None;
                let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                if guard.available_update.take().is_some() {
                    guard.sync_tray();
                }
            }
        }
        Ok(Err(err)) => {
            tracing::debug!(error = %err, "background update check failed");
        }
        Err(join_err) => {
            tracing::debug!(error = %join_err, "background update check task panicked");
        }
    }
}

async fn perform_manual_update_check(
    updater: &Arc<dyn Updater>,
    current_ver: &str,
    available_update: &Arc<RwLock<Option<ReleaseInfo>>>,
    shared: &Arc<Mutex<SharedDaemonState>>,
) {
    let updater = Arc::clone(updater);
    let ver_owned = current_ver.to_string();
    let res = tokio::task::spawn_blocking(move || updater.fetch_latest_release(&ver_owned)).await;

    match res {
        Ok(Ok(rel)) => {
            if is_newer_version(current_ver, &rel.version) {
                *available_update.write().unwrap_or_else(|e| e.into_inner()) = Some(rel.clone());
                {
                    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                    guard.available_update = Some(rel.version.clone());
                    guard.last_notified_update_version = Some(rel.version.clone());
                    guard.sync_tray();
                }
                notify_tray(
                    shared,
                    "Kasumi アップデート",
                    &format!(
                        "新しいバージョン v{} が公開されています。トレイメニューまたは > update から更新できます。",
                        rel.version
                    ),
                    false,
                );
            } else {
                *available_update.write().unwrap_or_else(|e| e.into_inner()) = None;
                {
                    let mut guard = shared.lock().unwrap_or_else(|e| e.into_inner());
                    guard.available_update = None;
                    guard.sync_tray();
                }
                notify_tray(
                    shared,
                    "Kasumi は最新です",
                    &format!("現在のバージョン (v{current_ver}) は最新です。"),
                    false,
                );
            }
        }
        Ok(Err(err)) => {
            tracing::warn!(error = %err, "manual update check failed");
            notify_tray(
                shared,
                "Kasumi アップデート確認失敗",
                &format!("アップデートの確認に失敗しました: {err}"),
                true,
            );
        }
        Err(join_err) => {
            tracing::warn!(error = %join_err, "manual update check task panicked");
            notify_tray(
                shared,
                "Kasumi アップデート確認失敗",
                &format!("アップデートの確認に失敗しました: {join_err}"),
                true,
            );
        }
    }
}

async fn perform_apply_update(
    updater: &Arc<dyn Updater>,
    launcher: &Arc<dyn AppLauncher>,
    rel: ReleaseInfo,
    current_exe_res: std::io::Result<PathBuf>,
    update_in_progress: &Arc<AtomicBool>,
    shared: &Arc<Mutex<SharedDaemonState>>,
    shutdown_tx: &watch::Sender<bool>,
) {
    if update_in_progress
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        tracing::info!("update apply already in progress; skipping duplicate request");
        return;
    }

    notify_tray(
        shared,
        "Kasumi アップデート",
        "アップデートをダウンロード・検証しています...",
        false,
    );

    let current_exe = match current_exe_res {
        Ok(path) => path,
        Err(err) => {
            update_in_progress.store(false, Ordering::Release);
            tracing::warn!(error = %err, "failed to resolve current_exe for self-update");
            notify_tray(
                shared,
                "Kasumi アップデート失敗",
                &format!("自動更新に失敗したためリリースページを開きます: {err}"),
                true,
            );
            let _ = launcher.open_url_or_path(&rel.html_url);
            return;
        }
    };

    let updater = Arc::clone(updater);
    let rel_for_blocking = rel.clone();
    let res = tokio::task::spawn_blocking(move || {
        updater.download_and_spawn_update(&rel_for_blocking, &current_exe)
    })
    .await;

    match res {
        Ok(Ok(())) => {
            tracing::info!(version = %rel.version, "update spawned; shutting down current daemon");
            let _ = shutdown_tx.send(true);
        }
        Ok(Err(err)) => {
            update_in_progress.store(false, Ordering::Release);
            tracing::warn!(error = %err, "self-update failed; opening release page as fallback");
            notify_tray(
                shared,
                "Kasumi アップデート失敗",
                &format!("自動更新に失敗したためリリースページを開きます: {err}"),
                true,
            );
            let _ = launcher.open_url_or_path(&rel.html_url);
        }
        Err(join_err) => {
            update_in_progress.store(false, Ordering::Release);
            tracing::warn!(error = %join_err, "self-update task panicked; opening release page");
            notify_tray(
                shared,
                "Kasumi アップデート失敗",
                &format!("自動更新に失敗したためリリースページを開きます: {join_err}"),
                true,
            );
            let _ = launcher.open_url_or_path(&rel.html_url);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kasumi_core::model::AppEntry;

    #[derive(Default)]
    struct MockTrayState {
        states: Mutex<Vec<TrayMenuState>>,
        notifications: Mutex<Vec<(String, String, bool)>>,
    }

    struct MockTrayHandle(Arc<MockTrayState>);
    impl TrayHandle for MockTrayHandle {
        fn stop(&self) {}
        fn update_state(&self, state: TrayMenuState) {
            self.0.states.lock().unwrap().push(state);
        }
        fn notify(&self, title: &str, body: &str, is_warning: bool) {
            self.0
                .notifications
                .lock()
                .unwrap()
                .push((title.to_string(), body.to_string(), is_warning));
        }
    }

    struct MockUpdater {
        fetch_res: Mutex<Result<ReleaseInfo, String>>,
        apply_res: Mutex<Result<(), String>>,
    }

    impl Updater for MockUpdater {
        fn fetch_latest_release(&self, _current_version: &str) -> Result<ReleaseInfo, PlatformError> {
            self.fetch_res
                .lock()
                .unwrap()
                .clone()
                .map_err(PlatformError::Os)
        }
        fn download_and_spawn_update(
            &self,
            _release: &ReleaseInfo,
            _current_exe: &Path,
        ) -> Result<(), PlatformError> {
            self.apply_res
                .lock()
                .unwrap()
                .clone()
                .map_err(PlatformError::Os)
        }
    }

    #[derive(Default)]
    struct MockLauncher {
        opened_urls: Mutex<Vec<String>>,
    }

    impl AppLauncher for MockLauncher {
        fn launch(&self, _entry: &AppEntry, _elevated: bool) -> Result<(), PlatformError> {
            Ok(())
        }
        fn open_install_dir(&self, _entry: &AppEntry) -> Result<(), PlatformError> {
            Ok(())
        }
        fn open_url_or_path(&self, target: &str) -> Result<(), PlatformError> {
            self.opened_urls.lock().unwrap().push(target.to_string());
            Ok(())
        }
    }

    fn make_shared(tray: Arc<MockTrayState>) -> Arc<Mutex<SharedDaemonState>> {
        Arc::new(Mutex::new(SharedDaemonState {
            config: Config::default(),
            last_config_raw: None,
            hotkey_handle: None,
            hotkey_label: "Alt+Space".to_string(),
            hotkey_conflict: false,
            autostart_enabled: false,
            is_scanning: false,
            available_update: None,
            last_notified_update_version: None,
            tray_handle: Some(Box::new(MockTrayHandle(tray))),
            app_watcher: None,
        }))
    }

    fn sample_release(ver: &str) -> ReleaseInfo {
        ReleaseInfo {
            version: ver.to_string(),
            tag_name: format!("v{ver}"),
            html_url: format!("https://github.com/misty-swan/kasumi/releases/tag/v{ver}"),
            installer_url: None,
            portable_zip_url: None,
            checksums_url: None,
        }
    }

    #[tokio::test]
    async fn background_and_manual_update_checks_and_apply_lifecycle() {
        let tray = Arc::new(MockTrayState::default());
        let shared = make_shared(Arc::clone(&tray));
        let available = Arc::new(RwLock::new(None));
        let mock_updater = Arc::new(MockUpdater {
            fetch_res: Mutex::new(Err("offline".into())),
            apply_res: Mutex::new(Err("hash mismatch".into())),
        });
        let updater_dyn: Arc<dyn Updater> = mock_updater.clone();

        perform_background_update_check(&updater_dyn, "0.2.0", &available, &shared).await;
        assert!(tray.notifications.lock().unwrap().is_empty());

        *mock_updater.fetch_res.lock().unwrap() = Ok(sample_release("0.3.0"));
        perform_background_update_check(&updater_dyn, "0.2.0", &available, &shared).await;
        perform_background_update_check(&updater_dyn, "0.2.0", &available, &shared).await;
        assert_eq!(tray.notifications.lock().unwrap().len(), 1);
        assert_eq!(
            tray.states.lock().unwrap().last().unwrap().available_update.as_deref(),
            Some("0.3.0")
        );

        *mock_updater.fetch_res.lock().unwrap() = Ok(sample_release("0.2.0"));
        perform_manual_update_check(&updater_dyn, "0.2.0", &available, &shared).await;
        assert!(available.read().unwrap().is_none());
        assert_eq!(
            tray.notifications.lock().unwrap().last().unwrap().0,
            "Kasumi は最新です"
        );

        let launcher = Arc::new(MockLauncher::default());
        let launcher_dyn: Arc<dyn AppLauncher> = launcher.clone();
        let in_progress = Arc::new(AtomicBool::new(false));
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let rel = sample_release("0.3.0");

        perform_apply_update(
            &updater_dyn,
            &launcher_dyn,
            rel.clone(),
            Ok(PathBuf::from("/tmp/kasumi.exe")),
            &in_progress,
            &shared,
            &shutdown_tx,
        )
        .await;
        assert!(!in_progress.load(Ordering::Acquire));
        assert!(!*shutdown_rx.borrow());
        assert_eq!(launcher.opened_urls.lock().unwrap().len(), 1);

        *mock_updater.apply_res.lock().unwrap() = Ok(());
        perform_apply_update(
            &updater_dyn,
            &launcher_dyn,
            rel,
            Ok(PathBuf::from("/tmp/kasumi.exe")),
            &in_progress,
            &shared,
            &shutdown_tx,
        )
        .await;
        assert!(*shutdown_rx.borrow());
    }

    struct MockHotkeyHandle {
        stopped: Arc<AtomicBool>,
    }

    impl HotkeyHandle for MockHotkeyHandle {
        fn stop(&self) {
            self.stopped.store(true, Ordering::SeqCst);
        }
    }

    struct MockHotkeyListener {
        conflict_label: String,
        registered: Mutex<Vec<String>>,
    }

    impl HotkeyListener for MockHotkeyListener {
        fn listen(
            &self,
            hotkey: HotkeySpec,
            _callback: Box<dyn Fn() + Send + Sync + 'static>,
        ) -> Result<Box<dyn HotkeyHandle>, PlatformError> {
            let label = hotkey.display_label();
            self.registered.lock().unwrap().push(label.clone());
            if label == self.conflict_label {
                return Err(PlatformError::HotkeyConflict(label));
            }
            Ok(Box::new(MockHotkeyHandle {
                stopped: Arc::new(AtomicBool::new(false)),
            }))
        }
    }

    #[derive(Default)]
    struct MockAutostartManager {
        enabled: AtomicBool,
    }

    impl AutostartManager for MockAutostartManager {
        fn is_enabled(&self) -> Result<bool, PlatformError> {
            Ok(self.enabled.load(Ordering::SeqCst))
        }
        fn enable(&self, _exe_path: &Path) -> Result<(), PlatformError> {
            self.enabled.store(true, Ordering::SeqCst);
            Ok(())
        }
        fn disable(&self) -> Result<(), PlatformError> {
            self.enabled.store(false, Ordering::SeqCst);
            Ok(())
        }
    }

    #[tokio::test]
    async fn reload_config_rolls_back_hotkey_on_conflict() {
        let dir = std::env::temp_dir().join(format!(
            "kasumi-daemon-rollback-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.toml");

        let mut cfg = Config::default();
        cfg.hotkey = "Ctrl+Space".to_string();
        cfg.ui_trim_after_secs = 42;
        let toml_text = kasumi_core::render_updated_config_toml(None, &cfg).unwrap();
        kasumi_platform::atomic_write_file(&cfg_path, toml_text.as_bytes()).unwrap();

        let tray = Arc::new(MockTrayState::default());
        let shared = make_shared(Arc::clone(&tray));
        let db = Arc::new(Mutex::new(Database::open_in_memory().unwrap()));
        let launcher: Arc<dyn AppLauncher> = Arc::new(MockLauncher::default());
        let app_provider = Arc::new(AppProvider::new(
            Vec::new(),
            Default::default(),
            db,
            Arc::clone(&launcher),
            dir.join("icons"),
        ));
        let web_fallback_flag = Arc::new(AtomicBool::new(true));
        let web_provider = Arc::new(WebProvider::new(
            Arc::clone(&launcher),
            Arc::clone(&web_fallback_flag),
        ));
        let ui_manager = Arc::new(UiManager::new(default_window_helper()));
        let ipc_server = Arc::new(IpcServer::new(
            Arc::new(Vec::new()),
            Arc::clone(&ui_manager),
            10,
        ));
        let hotkey_listener = Arc::new(MockHotkeyListener {
            conflict_label: "Ctrl+Space".to_string(),
            registered: Mutex::new(Vec::new()),
        });
        let autostart_manager: Arc<dyn AutostartManager> =
            Arc::new(MockAutostartManager::default());
        let updater: Arc<dyn Updater> = Arc::new(MockUpdater {
            fetch_res: Mutex::new(Err("unused".into())),
            apply_res: Mutex::new(Ok(())),
        });
        let (hotkey_tx, _hotkey_rx) = mpsc::channel(4);
        let (rescan_tx, _rescan_rx) = mpsc::channel(4);
        let (shutdown_tx, _shutdown_rx) = watch::channel(false);

        let ctx = ControlContext {
            config_path: cfg_path.clone(),
            config_path_arg: Some(cfg_path.clone()),
            shared: Arc::clone(&shared),
            ui_manager,
            ipc_server,
            app_provider,
            web_provider,
            web_fallback_flag,
            check_updates_enabled: Arc::new(AtomicBool::new(true)),
            available_update: Arc::new(RwLock::new(None)),
            update_in_progress: Arc::new(AtomicBool::new(false)),
            updater,
            scanner: default_scanner(),
            launcher,
            hotkey_listener: hotkey_listener.clone(),
            autostart_manager,
            hotkey_tx,
            rescan_tx,
            shutdown_tx,
        };

        let outcome = reload_config_if_changed(&ctx, false).await;
        assert!(outcome.ok);
        assert!(outcome.hotkey_conflict);
        assert_eq!(outcome.hotkey_label, "Alt+Space");
        assert!(outcome.error.is_none());

        let registered = hotkey_listener.registered.lock().unwrap().clone();
        assert_eq!(registered, vec!["Ctrl+Space".to_string(), "Alt+Space".to_string()]);

        {
            let guard = shared.lock().unwrap();
            assert!(guard.hotkey_handle.is_some());
            assert!(
                !guard.hotkey_conflict,
                "persistent daemon state must clear hotkey_conflict after successful rollback"
            );
            assert_eq!(guard.hotkey_label, "Alt+Space");
            assert_eq!(guard.config.hotkey, "Alt+Space");
            assert_eq!(guard.config.ui_trim_after_secs, 42);
        }
        assert!(
            !tray.states.lock().unwrap().last().unwrap().hotkey_conflict,
            "tray state must reflect non-conflicted rolled-back hotkey"
        );

        // 大文字小文字違いの同一ホットキーでは再登録が走らないこと（正規化ラベル比較）
        let mut same_norm_cfg = Config::default();
        same_norm_cfg.hotkey = "alt+space".to_string();
        same_norm_cfg.ui_trim_after_secs = 42;
        let same_toml = kasumi_core::render_updated_config_toml(None, &same_norm_cfg).unwrap();
        kasumi_platform::atomic_write_file(&cfg_path, same_toml.as_bytes()).unwrap();

        let outcome2 = reload_config_if_changed(&ctx, false).await;
        assert!(outcome2.ok);
        assert!(!outcome2.hotkey_conflict);
        assert_eq!(outcome2.hotkey_label, "Alt+Space");
        assert_eq!(
            hotkey_listener.registered.lock().unwrap().len(),
            2,
            "normalized identical hotkey must not trigger re-registration"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_autostart_in_file_uses_atomic_comment_preserving_write() {
        let dir = std::env::temp_dir().join(format!(
            "kasumi-daemon-autostart-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.toml");
        let bak_path = dir.join("config.toml.bak");

        let initial = "# custom comment\nhotkey = \"Alt+Space\"\nautostart = false\n";
        std::fs::write(&cfg_path, initial).unwrap();

        let mut cfg = Config::default();
        cfg.autostart = true;
        let updated = update_autostart_in_file(&cfg_path, &cfg).expect("atomic write should succeed");
        assert!(updated.contains("# custom comment"));
        assert!(updated.contains("autostart = true"));
        assert!(!bak_path.exists());

        let on_disk = std::fs::read_to_string(&cfg_path).unwrap();
        assert_eq!(on_disk, updated);

        let entries: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        assert_eq!(entries.len(), 1, "no temporary files should remain");

        // 構文破損時は .bak へ退避してから再生成・保存されること
        let broken = "hotkey = [unclosed";
        std::fs::write(&cfg_path, broken).unwrap();
        cfg.autostart = false;
        let recovered =
            update_autostart_in_file(&cfg_path, &cfg).expect("recovery write should succeed");
        assert_eq!(std::fs::read_to_string(&bak_path).unwrap(), broken);
        assert!(recovered.contains("autostart = false"));
        assert_eq!(
            kasumi_core::config::load_config(Some(&cfg_path)).unwrap(),
            cfg
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
