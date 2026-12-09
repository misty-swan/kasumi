use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kasumi_core::db::Database;
use kasumi_core::ipc::{read_frame, write_frame, DaemonToUi, UiToDaemon};
use kasumi_core::model::{AppEntry, AppSource, ExecuteOutcome, Provider, ACTION_LAUNCH};
use kasumi_daemon::ipc_server::IpcServer;
use kasumi_daemon::provider::AppProvider;
use kasumi_daemon::ui_manager::UiManager;
use kasumi_platform::{AppLauncher, PlatformError};
use tokio::sync::watch;

struct MockLauncher {
    launched: Arc<Mutex<Vec<(String, bool)>>>,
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
}

fn unique_endpoint() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id();
    #[cfg(windows)]
    {
        format!(r"\\.\pipe\kasumi-test-{}-{}", pid, nanos)
    }
    #[cfg(not(windows))]
    {
        std::env::temp_dir()
            .join(format!("kasumi-test-{}-{}.sock", pid, nanos))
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
        },
    ]
}

#[tokio::test]
async fn ipc_e2e_ping_search_execute_and_frecency() {
    let endpoint = unique_endpoint();
    let db = Arc::new(Mutex::new(Database::open_in_memory().expect("in-memory db")));
    let launched = Arc::new(Mutex::new(Vec::new()));
    let launcher = Arc::new(MockLauncher {
        launched: Arc::clone(&launched),
    });

    let provider = Arc::new(AppProvider::new(
        sample_apps(),
        Default::default(),
        db,
        launcher,
        Path::new("/tmp/kasumi-test-icons").to_path_buf(),
    ));

    let providers: Vec<Arc<dyn Provider>> = vec![provider];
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
    let resp: Option<DaemonToUi> = read_frame(&mut stream).await.expect("read pong");
    assert_eq!(resp, Some(DaemonToUi::Pong));

    // 2. Empty query search (alphabetical tie-break: Alpha Browser before Notepad)
    write_frame(
        &mut stream,
        &UiToDaemon::Search {
            seq: 1,
            query: String::new(),
        },
    )
    .await
    .expect("send empty search");
    match read_frame::<_, DaemonToUi>(&mut stream).await.expect("read search 1") {
        Some(DaemonToUi::SearchResults { seq, items }) => {
            assert_eq!(seq, 1);
            assert_eq!(items.len(), 2);
            assert_eq!(items[0].id, "win32:alpha");
        }
        other => panic!("unexpected response: {other:?}"),
    }

    // 3. Fuzzy search for "note"
    write_frame(
        &mut stream,
        &UiToDaemon::Search {
            seq: 2,
            query: "note".to_string(),
        },
    )
    .await
    .expect("send fuzzy search");
    match read_frame::<_, DaemonToUi>(&mut stream).await.expect("read search 2") {
        Some(DaemonToUi::SearchResults { seq, items }) => {
            assert_eq!(seq, 2);
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].id, "win32:notepad");
        }
        other => panic!("unexpected response: {other:?}"),
    }

    // 4. Execute Notepad -> CloseWindow + MockLauncher called
    write_frame(
        &mut stream,
        &UiToDaemon::Execute {
            item_id: "win32:notepad".to_string(),
            action_id: ACTION_LAUNCH.to_string(),
        },
    )
    .await
    .expect("send execute");
    let exec_resp: Option<DaemonToUi> = read_frame(&mut stream).await.expect("read exec result");
    assert_eq!(
        exec_resp,
        Some(DaemonToUi::ExecuteResult {
            outcome: ExecuteOutcome::CloseWindow
        })
    );
    assert_eq!(
        *launched.lock().unwrap(),
        vec![("win32:notepad".to_string(), false)]
    );

    // 5. Empty query search again -> Notepad should now rank first via Frecency!
    write_frame(
        &mut stream,
        &UiToDaemon::Search {
            seq: 3,
            query: String::new(),
        },
    )
    .await
    .expect("send post-exec search");
    match read_frame::<_, DaemonToUi>(&mut stream).await.expect("read search 3") {
        Some(DaemonToUi::SearchResults { seq, items }) => {
            assert_eq!(seq, 3);
            assert_eq!(items[0].id, "win32:notepad");
        }
        other => panic!("unexpected response: {other:?}"),
    }

    // 6. WindowHidden & ShutdownNotice cleanly accepted
    write_frame(&mut stream, &UiToDaemon::WindowHidden)
        .await
        .expect("send WindowHidden");
    write_frame(&mut stream, &UiToDaemon::ShutdownNotice)
        .await
        .expect("send ShutdownNotice");

    let _ = shutdown_tx.send(true);
    drop(stream);
    let _ = tokio::time::timeout(Duration::from_secs(2), server_task).await;

    #[cfg(unix)]
    let _ = std::fs::remove_file(&endpoint);
}
