//! インメモリ完結型のアプリケーション検索・起動プロバイダ（`AppProvider`）。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use kasumi_core::db::Database;
use kasumi_core::error::CoreError;
use kasumi_core::model::{
    AppEntry, ExecuteOutcome, Provider, SearchContext, SearchItem, UsageRecord, ACTION_LAUNCH,
    ACTION_LAUNCH_ELEVATED, ACTION_OPEN_DIR,
};
use kasumi_core::search::SearchEngine;
use kasumi_platform::AppLauncher;

/// インストール済みアプリケーションの検索および起動を担う `Provider` 実装。
///
/// 検索時はインメモリキャッシュ（`apps` / `usage`）のみを参照し、ディスク I/O を一切発生させない。
pub struct AppProvider {
    apps: RwLock<Arc<Vec<AppEntry>>>,
    usage: RwLock<Arc<HashMap<String, UsageRecord>>>,
    engine: Mutex<SearchEngine>,
    db: Arc<Mutex<Database>>,
    launcher: Arc<dyn AppLauncher>,
    icons_dir: PathBuf,
}

impl AppProvider {
    /// 初期ロード済みのアプリ一覧・利用履歴・DB・ランチャーから `AppProvider` を構築する。
    pub fn new(
        apps: Vec<AppEntry>,
        usage: HashMap<String, UsageRecord>,
        db: Arc<Mutex<Database>>,
        launcher: Arc<dyn AppLauncher>,
        icons_dir: PathBuf,
    ) -> Self {
        Self {
            apps: RwLock::new(Arc::new(apps)),
            usage: RwLock::new(Arc::new(usage)),
            engine: Mutex::new(SearchEngine::new()),
            db,
            launcher,
            icons_dir,
        }
    }

    /// インメモリのアプリ一覧キャッシュを差し替える。
    ///
    /// 新しいエントリの `icon_hash` が `None` の場合、既存のキャッシュにある `icon_hash` を引き継ぐ。
    pub fn reload_apps(&self, mut apps: Vec<AppEntry>) {
        let count = {
            let mut guard = self.apps.write().unwrap_or_else(|e| e.into_inner());
            let existing_hashes: HashMap<&str, &str> = guard
                .iter()
                .filter_map(|a| a.icon_hash.as_deref().map(|h| (a.id.as_str(), h)))
                .collect();

            for app in &mut apps {
                if app.icon_hash.is_none() {
                    if let Some(&hash) = existing_hashes.get(app.id.as_str()) {
                        app.icon_hash = Some(hash.to_string());
                    }
                }
            }

            let count = apps.len();
            *guard = Arc::new(apps);
            count
        };
        tracing::debug!(app_count = count, "reloaded in-memory app cache");
    }

    /// 指定アプリのインメモリ `icon_hash` を更新する。
    pub fn update_icon_hash(&self, app_id: &str, icon_hash: String) {
        let mut guard = self.apps.write().unwrap_or_else(|e| e.into_inner());
        let already_same = guard
            .iter()
            .find(|a| a.id == app_id)
            .is_some_and(|a| a.icon_hash.as_deref() == Some(icon_hash.as_str()));
        if already_same {
            return;
        }
        if let Some(entry) = Arc::make_mut(&mut *guard).iter_mut().find(|a| a.id == app_id) {
            entry.icon_hash = Some(icon_hash);
        }
    }

    /// 現在キャッシュされているアプリ一覧のスナップショットを返す。
    pub fn apps_snapshot(&self) -> Vec<AppEntry> {
        let apps = Arc::clone(&self.apps.read().unwrap_or_else(|e| e.into_inner()));
        (*apps).clone()
    }

    fn find_app(&self, item_id: &str) -> Option<AppEntry> {
        let apps = Arc::clone(&self.apps.read().unwrap_or_else(|e| e.into_inner()));
        apps.iter().find(|a| a.id == item_id).cloned()
    }

    fn record_launch(&self, item_id: &str) {
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);

        let updated = {
            let db_guard = self.db.lock().unwrap_or_else(|e| e.into_inner());
            db_guard.record_launch(item_id, now_unix)
        };

        match updated {
            Ok(record) => {
                let mut usage_guard = self.usage.write().unwrap_or_else(|e| e.into_inner());
                Arc::make_mut(&mut *usage_guard).insert(item_id.to_string(), record);
            }
            Err(err) => {
                tracing::warn!(item_id, error = %err, "failed to persist launch usage to SQLite");
                // DB 保存に失敗してもインメモリ側は更新しておく
                let mut usage_guard = self.usage.write().unwrap_or_else(|e| e.into_inner());
                let entry = Arc::make_mut(&mut *usage_guard)
                    .entry(item_id.to_string())
                    .or_insert_with(|| UsageRecord {
                        item_id: item_id.to_string(),
                        launch_count: 0,
                        last_used_at: now_unix,
                    });
                entry.launch_count = entry.launch_count.saturating_add(1);
                entry.last_used_at = now_unix;
            }
        }
    }
}

impl Provider for AppProvider {
    fn id(&self) -> &'static str {
        "apps"
    }

    fn search(&self, query: &str, ctx: &SearchContext) -> Vec<SearchItem> {
        let start = Instant::now();

        // RwLock の保持は Arc::clone のみに留め、検索処理・ログ出力中はロックを解放する
        let apps = Arc::clone(&self.apps.read().unwrap_or_else(|e| e.into_inner()));
        let usage = Arc::clone(&self.usage.read().unwrap_or_else(|e| e.into_inner()));

        let results = {
            let mut engine_guard = self.engine.lock().unwrap_or_else(|e| e.into_inner());
            engine_guard.search_apps(query, &apps, &usage, ctx, &self.icons_dir)
        };
        let elapsed = start.elapsed();

        tracing::debug!(
            provider = "apps",
            query_len = query.len(),
            candidates = apps.len(),
            results = results.len(),
            elapsed_us = elapsed.as_micros() as u64,
            elapsed_ms = elapsed.as_secs_f64() * 1000.0,
            "completed app search"
        );

        results
    }

    fn execute(&self, item_id: &str, action_id: &str) -> Result<ExecuteOutcome, CoreError> {
        let entry = match self.find_app(item_id) {
            Some(entry) => entry,
            None => {
                tracing::warn!(
                    item_id,
                    action_id,
                    "execute requested for unknown app"
                );
                return Err(CoreError::NotFound(format!("app not found: {item_id}")));
            }
        };

        tracing::info!(
            item_id = %entry.id,
            app_name = %entry.name,
            action_id,
            exec_path = ?entry.exec_path,
            aumid = ?entry.aumid,
            source = ?entry.source,
            "executing app action"
        );

        match action_id {
            ACTION_LAUNCH => {
                if let Err(err) = self.launcher.launch(&entry, false) {
                    tracing::error!(
                        item_id = %entry.id,
                        app_name = %entry.name,
                        action_id,
                        exec_path = ?entry.exec_path,
                        aumid = ?entry.aumid,
                        error = %err,
                        "failed to launch application"
                    );
                    return Err(CoreError::Other(format!(
                        "failed to launch '{}' ({}): {err}",
                        entry.name, entry.id
                    )));
                }
                self.record_launch(item_id);
                Ok(ExecuteOutcome::CloseWindow)
            }
            ACTION_LAUNCH_ELEVATED => {
                if let Err(err) = self.launcher.launch(&entry, true) {
                    tracing::error!(
                        item_id = %entry.id,
                        app_name = %entry.name,
                        action_id,
                        exec_path = ?entry.exec_path,
                        aumid = ?entry.aumid,
                        error = %err,
                        "failed to launch application elevated"
                    );
                    return Err(CoreError::Other(format!(
                        "failed to launch '{}' ({}) elevated: {err}",
                        entry.name, entry.id
                    )));
                }
                self.record_launch(item_id);
                Ok(ExecuteOutcome::CloseWindow)
            }
            ACTION_OPEN_DIR => {
                if let Err(err) = self.launcher.open_install_dir(&entry) {
                    tracing::error!(
                        item_id = %entry.id,
                        app_name = %entry.name,
                        action_id,
                        exec_path = ?entry.exec_path,
                        error = %err,
                        "failed to open application install directory"
                    );
                    return Err(CoreError::Other(format!(
                        "failed to open install dir for '{}' ({}): {err}",
                        entry.name, entry.id
                    )));
                }
                Ok(ExecuteOutcome::CloseWindow)
            }
            other => {
                tracing::warn!(
                    item_id = %entry.id,
                    app_name = %entry.name,
                    action_id = other,
                    "unsupported action requested for provider 'apps'"
                );
                Err(CoreError::InvalidAction(format!(
                    "unsupported action '{other}' for provider 'apps'"
                )))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kasumi_core::model::AppSource;
    use kasumi_platform::PlatformError;

    struct MockLauncher {
        launched: Mutex<Vec<(String, bool)>>,
        opened_dirs: Mutex<Vec<String>>,
    }

    impl MockLauncher {
        fn new() -> Self {
            Self {
                launched: Mutex::new(Vec::new()),
                opened_dirs: Mutex::new(Vec::new()),
            }
        }
    }

    impl AppLauncher for MockLauncher {
        fn launch(&self, entry: &AppEntry, elevated: bool) -> Result<(), PlatformError> {
            self.launched
                .lock()
                .unwrap()
                .push((entry.id.clone(), elevated));
            Ok(())
        }

        fn open_install_dir(&self, entry: &AppEntry) -> Result<(), PlatformError> {
            self.opened_dirs.lock().unwrap().push(entry.id.clone());
            Ok(())
        }
    }

    fn sample_app(id: &str, name: &str) -> AppEntry {
        AppEntry {
            id: id.to_string(),
            name: name.to_string(),
            alt_names: vec![],
            exec_path: Some(PathBuf::from(format!("/apps/{id}.exe"))),
            launch_args: None,
            working_dir: None,
            aumid: None,
            icon_hash: None,
            source: AppSource::StartMenu,
            updated_at: 1_700_000_000,
        }
    }

    #[test]
    fn search_and_execute_updates_usage() {
        let db = Arc::new(Mutex::new(Database::open_in_memory().unwrap()));
        let launcher = Arc::new(MockLauncher::new());
        let provider = AppProvider::new(
            vec![sample_app("vscode", "Visual Studio Code")],
            HashMap::new(),
            Arc::clone(&db),
            launcher.clone(),
            PathBuf::from("/tmp/icons"),
        );

        assert_eq!(provider.id(), "apps");

        let items = provider.search("vsc", &SearchContext::default());
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].id, "vscode");

        let outcome = provider.execute("vscode", ACTION_LAUNCH).unwrap();
        assert_eq!(outcome, ExecuteOutcome::CloseWindow);
        assert_eq!(
            *launcher.launched.lock().unwrap(),
            vec![("vscode".to_string(), false)]
        );

        let usage_in_db = db.lock().unwrap().load_all_usage().unwrap();
        assert_eq!(usage_in_db["vscode"].launch_count, 1);

        let outcome_dir = provider.execute("vscode", ACTION_OPEN_DIR).unwrap();
        assert_eq!(outcome_dir, ExecuteOutcome::CloseWindow);
        assert_eq!(
            *launcher.opened_dirs.lock().unwrap(),
            vec!["vscode".to_string()]
        );

        assert!(provider.execute("vscode", "unknown_action").is_err());
        assert!(provider.execute("missing", ACTION_LAUNCH).is_err());
    }
}
