//! Kasumi 常駐デーモン本体（`kasumi-daemon`）。

pub mod icon_cache;
pub mod ipc_server;
pub mod provider;
pub mod ui_manager;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use kasumi_core::config::{
    config_path as default_config_path, db_path, icons_dir, load_config, load_config_lenient,
    matches_exclusion_rule, save_default_config_if_missing_with_autostart, Config,
};
use kasumi_core::db::Database;
use kasumi_core::error::CoreError;
use kasumi_core::ipc::{ipc_endpoint, read_frame, write_frame, DaemonToUi, UiToDaemon};
use kasumi_core::model::Provider;
use kasumi_platform::{
    default_autostart_manager, default_hotkey_listener, default_icon_extractor, default_launcher,
    default_scanner, default_tray_icon, default_window_helper, should_exclude_entry, AppLauncher,
    AppScanner, AutostartManager, FileWatcher, HotkeyHandle, HotkeyListener, HotkeySpec,
    PlatformError, TrayAction, TrayHandle, TrayMenuState,
};
use tokio::sync::{mpsc, watch};

use crate::icon_cache::IconCacheManager;
use crate::ipc_server::IpcServer;
use crate::provider::{AppProvider, CalcProvider, SystemCommand, SystemProvider, WebProvider};
use crate::ui_manager::UiManager;

const RESCAN_DEBOUNCE: Duration = Duration::from_millis(750);
const MAX_RESCAN_DEBOUNCE: Duration = Duration::from_secs(3);
const CONFIG_WATCH_DEBOUNCE: Duration = Duration::from_millis(300);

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
        let guard = db.lock().unwrap_or_else(|e| e.into_inner());
        (
            guard.list_apps()?,
            guard.load_all_usage()?,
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

    let (rescan_tx, mut rescan_rx) = mpsc::channel::<()>(1);
    let (sys_cmd_tx, mut sys_cmd_rx) = mpsc::channel::<SystemCommand>(16);
    let web_fallback_flag = Arc::new(AtomicBool::new(config.web_fallback));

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
    let web_provider = Arc::new(WebProvider::new(
        Arc::clone(&launcher),
        Arc::clone(&web_fallback_flag),
    ));
    let system_provider = Arc::new(SystemProvider::new(
        sys_cmd_tx.clone(),
        Arc::clone(&launcher),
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
        calc_provider as Arc<dyn Provider>,
        web_provider as Arc<dyn Provider>,
        system_provider as Arc<dyn Provider>,
    ]);
    let ipc_server = Arc::new(IpcServer::new(
        providers,
        Arc::clone(&ui_manager),
        config.max_results,
    ));

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let scan_in_progress = Arc::new(AtomicBool::new(false));

    let (hotkey_tx, mut hotkey_rx) = mpsc::channel::<()>(8);
    let (hotkey_handle, hotkey_label, hotkey_conflict) =
        register_hotkey(&hotkey_listener, &config.hotkey, hotkey_tx.clone());

    let app_watcher = start_app_watcher(&scanner, &config.extra_scan_dirs, rescan_tx.clone());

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
            &format!("{hotkey_label} は他のアプリで使用中です。クリックして config.toml を変更できます。"),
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
                        while rescan_rx.try_recv().is_ok() {}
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

    let control_task = {
        let ctx = ControlContext {
            config_path: resolved_config_path.clone(),
            shared: Arc::clone(&shared_state),
            ui_manager: Arc::clone(&ui_manager),
            ipc_server: Arc::clone(&ipc_server),
            app_provider: Arc::clone(&app_provider),
            web_fallback_flag: Arc::clone(&web_fallback_flag),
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
                    Some(sys_cmd) = sys_cmd_rx.recv() => {
                        let mapped = match sys_cmd {
                            SystemCommand::OpenConfig => TrayAction::OpenConfig,
                            SystemCommand::ReloadConfig => TrayAction::ReloadConfig,
                            SystemCommand::RebuildIndex => TrayAction::RebuildIndex,
                            SystemCommand::ToggleAutostart => TrayAction::ToggleAutostart,
                            SystemCommand::Quit => TrayAction::Exit,
                        };
                        if handle_tray_action(&ctx, mapped).await {
                            break;
                        }
                    }
                    Some(()) = cfg_watch_rx.recv() => {
                        cfg_debounce = Some(tokio::time::Instant::now() + CONFIG_WATCH_DEBOUNCE);
                    }
                    () = sleep_fut => {
                        cfg_debounce = None;
                        reload_config_if_changed(&ctx, true).await;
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
    let _ = control_task.await;

    if let Some(err) = ipc_error {
        return Err(Box::new(err));
    }

    tracing::info!("kasumi daemon shut down cleanly");
    Ok(())
}

struct ControlContext {
    config_path: PathBuf,
    shared: Arc<Mutex<SharedDaemonState>>,
    ui_manager: Arc<UiManager>,
    ipc_server: Arc<IpcServer>,
    app_provider: Arc<AppProvider>,
    web_fallback_flag: Arc<AtomicBool>,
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
            reload_config_if_changed(ctx, false).await;
            false
        }
        TrayAction::ToggleAutostart => {
            toggle_autostart(ctx);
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
    let current = ctx
        .shared
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .autostart_enabled;
    let target = !current;

    let res = if target {
        std::env::current_exe()
            .map_err(PlatformError::Io)
            .and_then(|exe| ctx.autostart_manager.enable(&exe))
    } else {
        ctx.autostart_manager.disable()
    };

    match res {
        Ok(()) => {
            let updated_raw = update_autostart_in_file(&ctx.config_path, target);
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

fn update_autostart_in_file(path: &Path, enabled: bool) -> Option<String> {
    let content = std::fs::read_to_string(path).ok()?;
    let mut lines: Vec<String> = Vec::new();
    let mut replaced = false;
    let mut in_section = false;

    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && !replaced && !in_section {
            lines.push(format!("autostart = {enabled}"));
            replaced = true;
            in_section = true;
        } else if trimmed.starts_with('[') {
            in_section = true;
        }

        if !in_section && !replaced {
            if let Some(rest) = trimmed.strip_prefix("autostart") {
                if rest.trim_start().starts_with('=') {
                    lines.push(format!("autostart = {enabled}"));
                    replaced = true;
                    continue;
                }
            }
        }
        lines.push(line.to_string());
    }

    if !replaced {
        lines.push(format!("autostart = {enabled}"));
    }
    let mut next = lines.join("\n");
    next.push('\n');
    std::fs::write(path, &next).ok()?;
    Some(next)
}

async fn reload_config_if_changed(ctx: &ControlContext, from_watcher: bool) {
    let raw_content = std::fs::read_to_string(&ctx.config_path).ok();
    if from_watcher {
        let Some(ref raw) = raw_content else {
            return;
        };
        let unchanged = {
            let guard = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
            guard.last_config_raw.as_deref() == Some(raw.as_str())
        };
        if unchanged {
            return;
        }
    }

    if let Some(raw) = raw_content {
        ctx.shared
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .last_config_raw = Some(raw);
    }

    let new_config = match load_config(Some(&ctx.config_path)) {
        Ok(cfg) => cfg,
        Err(err) => {
            tracing::warn!(error = %err, "config reload failed; keeping previous valid config");
            notify_tray(
                &ctx.shared,
                "Kasumi 設定リロード失敗",
                &format!("config.toml の構文エラーのため直前の設定を維持します: {err}"),
                true,
            );
            return;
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

    let mut conflict_notify: Option<String> = None;
    if new_config.hotkey != old_config.hotkey || old_conflict {
        {
            let mut guard = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(old_h) = guard.hotkey_handle.take() {
                old_h.stop();
            }
        }
        let (handle, label, conflict) =
            register_hotkey(&ctx.hotkey_listener, &new_config.hotkey, ctx.hotkey_tx.clone());
        if conflict {
            conflict_notify = Some(label.clone());
        }
        let mut guard = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        guard.hotkey_handle = handle;
        guard.hotkey_label = label;
        guard.hotkey_conflict = conflict;
    }

    let mut next_autostart = old_autostart;
    if new_config.autostart != old_autostart {
        let res = if new_config.autostart {
            std::env::current_exe()
                .map_err(PlatformError::Io)
                .and_then(|exe| ctx.autostart_manager.enable(&exe))
        } else {
            ctx.autostart_manager.disable()
        };
        if res.is_ok() {
            next_autostart = new_config.autostart;
        }
    }

    ctx.app_provider.update_search_config(&new_config);
    ctx.web_fallback_flag
        .store(new_config.web_fallback, Ordering::Relaxed);
    ctx.ipc_server.set_max_results(new_config.max_results);

    if new_config.ui_idle_timeout_secs != old_config.ui_idle_timeout_secs
        || new_config.reset_ime_on_show != old_config.reset_ime_on_show
        || new_config.monitor_policy != old_config.monitor_policy
    {
        ctx.ui_manager
            .notify_config_updated(
                new_config.ui_idle_timeout_secs,
                new_config.reset_ime_on_show,
                new_config.monitor_policy,
            )
            .await;
    }

    let dirs_changed = new_config.extra_scan_dirs != old_config.extra_scan_dirs;
    let excl_changed = new_config.excluded_apps != old_config.excluded_apps;
    let new_watcher = if dirs_changed {
        start_app_watcher(&ctx.scanner, &new_config.extra_scan_dirs, ctx.rescan_tx.clone())
    } else {
        None
    };

    {
        let mut guard = ctx.shared.lock().unwrap_or_else(|e| e.into_inner());
        guard.autostart_enabled = next_autostart;
        if dirs_changed {
            guard.app_watcher = new_watcher;
        }
        guard.config = new_config;
        guard.sync_tray();
    }

    if let Some(label) = conflict_notify {
        notify_tray(
            &ctx.shared,
            "Kasumi ホットキー競合",
            &format!("{label} は他のアプリで使用中です。クリックして config.toml を変更できます。"),
            true,
        );
    }

    if dirs_changed || excl_changed {
        let _ = ctx.rescan_tx.try_send(());
    }
    tracing::info!("configuration hot-reloaded");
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
        (guard.config.extra_scan_dirs.clone(), guard.config.excluded_apps.clone())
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
