use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kasumi_core::db::Database;
use kasumi_core::ipc::{read_frame, write_frame, DaemonToUi, UiToDaemon};
use kasumi_core::model::{AppEntry, AppSource, ExecuteOutcome, Provider, ACTION_LAUNCH};
use kasumi_daemon::ipc_server::{
    DaemonControlRequest, DaemonStatusInfo, IpcServer, ReloadOutcome,
};
use kasumi_daemon::provider::{AppProvider, CalcProvider};
use kasumi_daemon::send_cli_command_to_endpoint;
use kasumi_daemon::ui_manager::UiManager;
use kasumi_platform::{AppLauncher, PlatformError};
use tokio::sync::{mpsc, watch};

#[derive(Default)]
struct MockLauncher {
    launched: Mutex<Vec<(String, bool)>>,
    clipboard: Mutex<Option<String>>,
}

impl AppLauncher for MockLauncher {
    fn launch(&self, entry: &AppEntry, elevated: bool) -> Result<(), PlatformError> {
        self.launched
            .lock()
            .unwrap()
            .push((entry.id.clone(), elevated));
        Ok(())
    }

    fn open_install_dir(&self, _entry: &AppEntry) -> Result<(), PlatformError> {
        Ok(())
    }

    fn set_clipboard_text(&self, text: &str) -> Result<(), PlatformError> {
        *self.clipboard.lock().unwrap() = Some(text.to_string());
        Ok(())
    }
}

fn unique_endpoint() -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id();
    #[cfg(windows)]
    {
        format!(r"\\.\pipe\kasumi-test-{}-{}-{}", pid, nanos, seq)
    }
    #[cfg(not(windows))]
    {
        std::env::temp_dir()
            .join(format!("kasumi-test-{}-{}-{}.sock", pid, nanos, seq))
            .to_string_lossy()
            .into_owned()
    }
}

#[cfg(unix)]
async fn connect_client(endpoint: &str) -> tokio::net::UnixStream {
    for _ in 0..40 {
        if let Ok(stream) = tokio::net::UnixStream::connect(endpoint).await {
            return stream;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("failed to connect to Unix IPC test server at {endpoint}");
}

#[cfg(windows)]
async fn connect_client(endpoint: &str) -> tokio::net::windows::named_pipe::NamedPipeClient {
    for _ in 0..40 {
        if let Ok(client) = tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint) {
            return client;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("failed to connect to Named Pipe IPC test server at {endpoint}");
}

fn sample_apps() -> Vec<AppEntry> {
    vec![
        AppEntry {
            id: "win32:alpha".to_string(),
            name: "Alpha Browser".to_string(),
            alt_names: vec!["browser".to_string()],
            exec_path: Some(PathBuf::from("C:\\Apps\\alpha.exe")),
            launch_args: None,
            working_dir: None,
            aumid: None,
            icon_hash: None,
            source: AppSource::StartMenu,
            updated_at: 1000,
            shortcut_path: None,
        },
        AppEntry {
            id: "win32:notepad".to_string(),
            name: "Notepad".to_string(),
            alt_names: vec!["メモ帳".to_string()],
            exec_path: Some(PathBuf::from("C:\\Windows\\notepad.exe")),
            launch_args: None,
            working_dir: None,
            aumid: None,
            icon_hash: None,
            source: AppSource::StartMenu,
            updated_at: 1000,
            shortcut_path: None,
        },
    ]
}

#[tokio::test]
async fn ipc_e2e_ping_search_execute_frecency_and_calc() {
    let endpoint = unique_endpoint();
    let db = Arc::new(Mutex::new(Database::open_in_memory().expect("in-memory db")));
    let launcher = Arc::new(MockLauncher::default());

    let app_provider = Arc::new(AppProvider::new(
        sample_apps(),
        Default::default(),
        db,
        launcher.clone(),
        Path::new("/tmp/kasumi-test-icons").to_path_buf(),
    ));
    let calc_provider = Arc::new(CalcProvider::new(launcher.clone()));

    let providers: Vec<Arc<dyn Provider>> = vec![app_provider, calc_provider];
    let ui_manager = Arc::new(UiManager::new(kasumi_platform::default_window_helper()));
    let server = Arc::new(IpcServer::new(Arc::new(providers), ui_manager, 10));

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let server_endpoint = endpoint.clone();
    let server_task = tokio::spawn(async move {
        let _ = server.run_on_endpoint(&server_endpoint, shutdown_rx).await;
    });

    let mut stream = connect_client(&endpoint).await;

    // 1. Ping -> Pong
    write_frame(&mut stream, &UiToDaemon::Ping).await.expect("send ping");
    assert_eq!(
        read_frame::<_, DaemonToUi>(&mut stream).await.expect("read pong"),
        Some(DaemonToUi::Pong)
    );

    // 2. Empty query search
    write_frame(&mut stream, &UiToDaemon::Search { seq: 1, query: String::new() })
        .await
        .unwrap();
    match read_frame::<_, DaemonToUi>(&mut stream).await.unwrap() {
        Some(DaemonToUi::SearchResults { seq: 1, items }) => {
            assert_eq!(items.len(), 2);
            assert_eq!(items[0].id, "win32:alpha");
        }
        other => panic!("unexpected response: {other:?}"),
    }

    // 3. Execute Notepad -> CloseWindow + Frecency boost
    write_frame(
        &mut stream,
        &UiToDaemon::Execute {
            item_id: "win32:notepad".to_string(),
            action_id: ACTION_LAUNCH.to_string(),
            query: "note".to_string(),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        read_frame::<_, DaemonToUi>(&mut stream).await.unwrap(),
        Some(DaemonToUi::ExecuteResult {
            outcome: ExecuteOutcome::CloseWindow
        })
    );

    write_frame(&mut stream, &UiToDaemon::Search { seq: 2, query: String::new() })
        .await
        .unwrap();
    match read_frame::<_, DaemonToUi>(&mut stream).await.unwrap() {
        Some(DaemonToUi::SearchResults { seq: 2, items }) => {
            assert_eq!(items[0].id, "win32:notepad");
        }
        other => panic!("unexpected response: {other:?}"),
    }

    // 4. CalcProvider E2E: search + copy + update_query
    write_frame(&mut stream, &UiToDaemon::Search { seq: 3, query: "10 + 32".to_string() })
        .await
        .unwrap();
    match read_frame::<_, DaemonToUi>(&mut stream).await.unwrap() {
        Some(DaemonToUi::SearchResults { seq: 3, items }) => {
            assert_eq!(items[0].id, "calc:42");
            assert_eq!(items[0].title, "= 42");
        }
        other => panic!("unexpected calc search: {other:?}"),
    }

    write_frame(
        &mut stream,
        &UiToDaemon::Execute {
            item_id: "calc:42".to_string(),
            action_id: "copy".to_string(),
            query: "10 + 32".to_string(),
        },
    )
    .await
    .unwrap();
    assert_eq!(
        read_frame::<_, DaemonToUi>(&mut stream).await.unwrap(),
        Some(DaemonToUi::ExecuteResult {
            outcome: ExecuteOutcome::CloseWindow
        })
    );
    assert_eq!(launcher.clipboard.lock().unwrap().as_deref(), Some("42"));

    // 5. Unknown item returns ExecuteError
    write_frame(
        &mut stream,
        &UiToDaemon::Execute {
            item_id: "nonexistent".to_string(),
            action_id: ACTION_LAUNCH.to_string(),
            query: String::new(),
        },
    )
    .await
    .unwrap();
    assert!(matches!(
        read_frame::<_, DaemonToUi>(&mut stream).await.unwrap(),
        Some(DaemonToUi::ExecuteError { .. })
    ));

    let _ = shutdown_tx.send(true);
    drop(stream);
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
    #[cfg(unix)]
    let _ = std::fs::remove_file(&endpoint);
}

#[tokio::test]
async fn ipc_e2e_register_ui_handshake_and_trigger_show_isolation() {
    let endpoint = unique_endpoint();
    let providers: Vec<Arc<dyn Provider>> = Vec::new();
    let ui_manager = Arc::new(UiManager::new(kasumi_platform::default_window_helper()));
    let server = Arc::new(IpcServer::new(Arc::new(providers), ui_manager, 10));

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let server_endpoint = endpoint.clone();
    let server_task = tokio::spawn(async move {
        let _ = server.run_on_endpoint(&server_endpoint, shutdown_rx).await;
    });

    // Attach persistent warm UI connection via RegisterUi
    let mut ui_stream = connect_client(&endpoint).await;
    write_frame(&mut ui_stream, &UiToDaemon::RegisterUi)
        .await
        .unwrap();
    let initial_cfg: Option<DaemonToUi> = read_frame(&mut ui_stream).await.unwrap();
    assert!(matches!(initial_cfg, Some(DaemonToUi::ConfigUpdated { .. })));

    // Separate one-shot CLI connection sends TriggerShow -> must NOT detach ui_stream
    send_cli_command_to_endpoint(&endpoint, UiToDaemon::TriggerShow)
        .await
        .expect("CLI TriggerShow should receive Pong");

    let pushed: Option<DaemonToUi> = tokio::time::timeout(
        Duration::from_secs(2),
        read_frame::<_, DaemonToUi>(&mut ui_stream),
    )
    .await
    .expect("timeout waiting for Show on ui_stream")
    .unwrap();
    assert_eq!(pushed, Some(DaemonToUi::Show));

    // Another transient Ping connection closes immediately -> ui_stream stays attached
    {
        let mut ping_stream = connect_client(&endpoint).await;
        write_frame(&mut ping_stream, &UiToDaemon::Ping)
            .await
            .unwrap();
        assert_eq!(
            read_frame::<_, DaemonToUi>(&mut ping_stream).await.unwrap(),
            Some(DaemonToUi::Pong)
        );
    }
    tokio::time::sleep(Duration::from_millis(30)).await;

    send_cli_command_to_endpoint(&endpoint, UiToDaemon::TriggerShow)
        .await
        .expect("second CLI TriggerShow should still push Show to warm UI");
    let pushed_again: Option<DaemonToUi> = tokio::time::timeout(
        Duration::from_secs(2),
        read_frame::<_, DaemonToUi>(&mut ui_stream),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(pushed_again, Some(DaemonToUi::Show));

    let _ = shutdown_tx.send(true);
    drop(ui_stream);
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
    #[cfg(unix)]
    let _ = std::fs::remove_file(&endpoint);
}

#[tokio::test]
async fn ipc_e2e_query_item_affinity_learning() {
    let endpoint = unique_endpoint();
    let db = Arc::new(Mutex::new(Database::open_in_memory().unwrap()));
    let launcher = Arc::new(MockLauncher::default());
    let apps = vec![
        AppEntry {
            id: "win32:code_alpha".to_string(),
            name: "Code Alpha".to_string(),
            alt_names: vec![],
            exec_path: Some(PathBuf::from("C:\\Apps\\code_alpha.exe")),
            launch_args: None,
            working_dir: None,
            aumid: None,
            icon_hash: None,
            source: AppSource::StartMenu,
            updated_at: 1000,
            shortcut_path: None,
        },
        AppEntry {
            id: "win32:code_beta".to_string(),
            name: "Code Beta".to_string(),
            alt_names: vec![],
            exec_path: Some(PathBuf::from("C:\\Apps\\code_beta.exe")),
            launch_args: None,
            working_dir: None,
            aumid: None,
            icon_hash: None,
            source: AppSource::StartMenu,
            updated_at: 1000,
            shortcut_path: None,
        },
    ];

    let app_provider = Arc::new(AppProvider::new(
        apps,
        Default::default(),
        db,
        launcher,
        Path::new("/tmp/kasumi-test-icons").to_path_buf(),
    ));
    let ui_manager = Arc::new(UiManager::new(kasumi_platform::default_window_helper()));
    let server = Arc::new(IpcServer::new(
        Arc::new(vec![app_provider as Arc<dyn Provider>]),
        ui_manager,
        10,
    ));

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let server_endpoint = endpoint.clone();
    let server_task = tokio::spawn(async move {
        let _ = server.run_on_endpoint(&server_endpoint, shutdown_rx).await;
    });

    let mut stream = connect_client(&endpoint).await;

    // Initially "Code Alpha" comes before "Code Beta"
    write_frame(&mut stream, &UiToDaemon::Search { seq: 1, query: "code".to_string() })
        .await
        .unwrap();
    match read_frame::<_, DaemonToUi>(&mut stream).await.unwrap() {
        Some(DaemonToUi::SearchResults { items, .. }) => {
            assert_eq!(items[0].id, "win32:code_alpha");
        }
        other => panic!("unexpected: {other:?}"),
    }

    // Select "Code Beta" for query "code" twice
    for _ in 0..2 {
        write_frame(
            &mut stream,
            &UiToDaemon::Execute {
                item_id: "win32:code_beta".to_string(),
                action_id: ACTION_LAUNCH.to_string(),
                query: "code".to_string(),
            },
        )
        .await
        .unwrap();
        let _ = read_frame::<_, DaemonToUi>(&mut stream).await.unwrap();
    }

    // Now "Code Beta" ranks #1 for query "code" via Query-Item Affinity!
    write_frame(&mut stream, &UiToDaemon::Search { seq: 2, query: "code".to_string() })
        .await
        .unwrap();
    match read_frame::<_, DaemonToUi>(&mut stream).await.unwrap() {
        Some(DaemonToUi::SearchResults { items, .. }) => {
            assert_eq!(items[0].id, "win32:code_beta");
        }
        other => panic!("unexpected: {other:?}"),
    }

    let _ = shutdown_tx.send(true);
    drop(stream);
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
    #[cfg(unix)]
    let _ = std::fs::remove_file(&endpoint);
}

#[tokio::test]
async fn ipc_e2e_control_commands_do_not_detach_prewarmed_ui() {
    let endpoint = unique_endpoint();
    let providers: Vec<Arc<dyn Provider>> = Vec::new();
    let ui_manager = Arc::new(UiManager::new(kasumi_platform::default_window_helper()));
    let (control_tx, mut control_rx) = mpsc::channel::<DaemonControlRequest>(16);
    let server = Arc::new(
        IpcServer::new(Arc::new(providers), ui_manager, 10).with_control_tx(control_tx),
    );

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let server_endpoint = endpoint.clone();
    let server_task = tokio::spawn(async move {
        let _ = server.run_on_endpoint(&server_endpoint, shutdown_rx).await;
    });

    let rebuild_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let open_settings_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let rebuild_count_clone = Arc::clone(&rebuild_count);
    let open_settings_count_clone = Arc::clone(&open_settings_count);

    let control_task = tokio::spawn(async move {
        while let Some(req) = control_rx.recv().await {
            match req {
                DaemonControlRequest::ReloadConfig { reply } => {
                    let _ = reply.send(ReloadOutcome {
                        ok: true,
                        hotkey_label: "Alt+Space".to_string(),
                        hotkey_conflict: false,
                        autostart_synced: true,
                        rescan_triggered: true,
                        error: None,
                    });
                }
                DaemonControlRequest::GetDaemonStatus { reply } => {
                    let _ = reply.send(DaemonStatusInfo {
                        hotkey_label: "Alt+Space".to_string(),
                        hotkey_conflict: false,
                        autostart_enabled: true,
                        is_scanning: false,
                    });
                }
                DaemonControlRequest::RebuildIndex => {
                    rebuild_count_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
                DaemonControlRequest::OpenSettings => {
                    open_settings_count_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            }
        }
    });

    // Attach persistent warm UI session via RegisterUi
    let mut ui_stream = connect_client(&endpoint).await;
    write_frame(&mut ui_stream, &UiToDaemon::RegisterUi)
        .await
        .unwrap();
    let initial_cfg: Option<DaemonToUi> = read_frame(&mut ui_stream).await.unwrap();
    assert!(matches!(
        initial_cfg,
        Some(DaemonToUi::ConfigUpdated {
            ui_trim_after_secs: 60,
            ..
        })
    ));

    // 1. One-shot ReloadConfig
    {
        let mut s = connect_client(&endpoint).await;
        write_frame(&mut s, &UiToDaemon::ReloadConfig).await.unwrap();
        assert_eq!(
            read_frame::<_, DaemonToUi>(&mut s).await.unwrap(),
            Some(DaemonToUi::ConfigReloadResult {
                ok: true,
                hotkey_label: "Alt+Space".to_string(),
                hotkey_conflict: false,
                autostart_synced: true,
                rescan_triggered: true,
                error: None,
            })
        );
    }

    // 2. One-shot GetDaemonStatus
    {
        let mut s = connect_client(&endpoint).await;
        write_frame(&mut s, &UiToDaemon::GetDaemonStatus)
            .await
            .unwrap();
        assert_eq!(
            read_frame::<_, DaemonToUi>(&mut s).await.unwrap(),
            Some(DaemonToUi::DaemonStatus {
                hotkey_label: "Alt+Space".to_string(),
                hotkey_conflict: false,
                autostart_enabled: true,
                is_scanning: false,
            })
        );
    }

    // 3. One-shot RebuildIndex -> Pong
    send_cli_command_to_endpoint(&endpoint, UiToDaemon::RebuildIndex)
        .await
        .expect("RebuildIndex should return Pong");

    // 4. One-shot OpenSettings -> Pong
    send_cli_command_to_endpoint(&endpoint, UiToDaemon::OpenSettings)
        .await
        .expect("OpenSettings should return Pong");

    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(rebuild_count.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        open_settings_count.load(std::sync::atomic::Ordering::SeqCst),
        1
    );

    // Warm UI session must still be attached and receive Show
    send_cli_command_to_endpoint(&endpoint, UiToDaemon::TriggerShow)
        .await
        .expect("TriggerShow should push Show to warm UI");
    let pushed: Option<DaemonToUi> = tokio::time::timeout(
        Duration::from_secs(2),
        read_frame::<_, DaemonToUi>(&mut ui_stream),
    )
    .await
    .expect("timeout waiting for Show on warm UI stream")
    .unwrap();
    assert_eq!(pushed, Some(DaemonToUi::Show));

    let _ = shutdown_tx.send(true);
    drop(ui_stream);
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;
    control_task.abort();
    #[cfg(unix)]
    let _ = std::fs::remove_file(&endpoint);
}
