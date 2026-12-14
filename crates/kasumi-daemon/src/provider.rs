//! インメモリ完結型の検索・実行プロバイダ群（`AppProvider`, `CalcProvider`, `WebProvider`, `SystemProvider`）。

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use kasumi_core::calc::evaluate_expression;
use kasumi_core::config::Config;
use kasumi_core::db::Database;
use kasumi_core::error::CoreError;
use kasumi_core::model::{
    Action, AppEntry, ExecuteOutcome, Provider, QueryAffinityRecord, SearchContext, SearchItem,
    UsageRecord, ACTION_COPY_PATH, ACTION_LAUNCH, ACTION_LAUNCH_ELEVATED, ACTION_OPEN_DIR,
};
use kasumi_core::romaji::romaji_to_hiragana;
use kasumi_core::search::{normalize_query_key, SearchEngine, SearchOptions};
use kasumi_platform::AppLauncher;
use tokio::sync::mpsc;

#[derive(Default, Clone)]
struct AppSearchConfig {
    aliases: BTreeMap<String, String>,
    pinned_apps: Vec<String>,
    excluded_apps: Vec<String>,
}

/// インストール済みアプリケーションの検索および起動を担う `Provider` 実装。
pub struct AppProvider {
    apps: RwLock<Arc<Vec<AppEntry>>>,
    usage: RwLock<Arc<HashMap<String, UsageRecord>>>,
    query_affinity: RwLock<Arc<BTreeMap<String, Vec<QueryAffinityRecord>>>>,
    search_config: RwLock<Arc<AppSearchConfig>>,
    rescan_tx: RwLock<Option<mpsc::Sender<()>>>,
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
            query_affinity: RwLock::new(Arc::new(BTreeMap::new())),
            search_config: RwLock::new(Arc::new(AppSearchConfig::default())),
            rescan_tx: RwLock::new(None),
            engine: Mutex::new(SearchEngine::new()),
            db,
            launcher,
            icons_dir,
        }
    }

    /// SQLite からロードした Query-Item Affinity 履歴をセットする。
    pub fn set_query_affinity(&self, affinity: BTreeMap<String, Vec<QueryAffinityRecord>>) {
        let mut guard = self.query_affinity.write().unwrap_or_else(|e| e.into_inner());
        *guard = Arc::new(affinity);
    }

    /// 検索設定（`aliases` / `pinned_apps` / `excluded_apps`）を即時反映する。
    pub fn update_search_config(&self, config: &Config) {
        let next = AppSearchConfig {
            aliases: config.aliases.clone(),
            pinned_apps: config.pinned_apps.clone(),
            excluded_apps: config.excluded_apps.clone(),
        };
        let mut guard = self.search_config.write().unwrap_or_else(|e| e.into_inner());
        *guard = Arc::new(next);
    }

    /// アンインストール残骸検知時に自動再スキャンを要求するチャネルを登録する。
    pub fn set_rescan_sender(&self, tx: mpsc::Sender<()>) {
        let mut guard = self.rescan_tx.write().unwrap_or_else(|e| e.into_inner());
        *guard = Some(tx);
    }

    /// インメモリのアプリ一覧キャッシュを差し替える。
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
        let now_unix = current_unix_timestamp();
        let updated = {
            let db_guard = self.db.lock().unwrap_or_else(|e| e.into_inner());
            db_guard.record_launch(item_id, now_unix)
        };

        let mut usage_guard = self.usage.write().unwrap_or_else(|e| e.into_inner());
        match updated {
            Ok(record) => {
                Arc::make_mut(&mut *usage_guard).insert(item_id.to_string(), record);
            }
            Err(err) => {
                tracing::warn!(item_id, error = %err, "failed to persist launch usage to SQLite");
                let entry = Arc::make_mut(&mut *usage_guard)
                    .entry(item_id.to_string())
                    .or_insert_with(|| UsageRecord {
                        item_id: item_id.to_string(),
                        launch_count: 0,
                        last_used_at: now_unix, ewma_milli: 0 });
                entry.launch_count = entry.launch_count.saturating_add(1);
                entry.last_used_at = now_unix;
            }
        }
    }

    fn record_query_affinity(&self, raw_query: &str, item_id: &str) {
        let norm_key = normalize_query_key(raw_query);
        if norm_key.is_empty() {
            return;
        }
        let now_unix = current_unix_timestamp();

        let persisted = {
            let db_guard = self.db.lock().unwrap_or_else(|e| e.into_inner());
            db_guard.record_query_affinity(&norm_key, item_id, now_unix)
        };

        let mut aff_guard = self
            .query_affinity
            .write()
            .unwrap_or_else(|e| e.into_inner());
        match persisted {
            Ok(Some(record)) => {
                let list = Arc::make_mut(&mut *aff_guard)
                    .entry(record.norm_query.clone())
                    .or_default();
                if let Some(existing) = list.iter_mut().find(|r| r.item_id == record.item_id) {
                    *existing = record;
                } else {
                    list.push(record);
                }
                list.sort_by(|a, b| {
                    b.select_count
                        .cmp(&a.select_count)
                        .then_with(|| b.last_used_at.cmp(&a.last_used_at))
                });
            }
            Ok(None) => {}
            Err(err) => {
                tracing::warn!(item_id, error = %err, "failed to persist query affinity to SQLite");
                let key: String = norm_key.chars().take(32).collect();
                if !key.is_empty() {
                    let list = Arc::make_mut(&mut *aff_guard).entry(key.clone()).or_default();
                    if let Some(existing) = list.iter_mut().find(|r| r.item_id == item_id) {
                        existing.select_count = existing.select_count.saturating_add(1);
                        existing.last_used_at = now_unix;
                    } else {
                        list.push(QueryAffinityRecord {
                            norm_query: key,
                            item_id: item_id.to_string(),
                            select_count: 1,
                            last_used_at: now_unix, ewma_milli: 0 });
                    }
                    list.sort_by(|a, b| {
                        b.select_count
                            .cmp(&a.select_count)
                            .then_with(|| b.last_used_at.cmp(&a.last_used_at))
                    });
                }
            }
        }
    }

    fn handle_launch_failure(&self, entry: &AppEntry, err: kasumi_platform::PlatformError) -> CoreError {
        if let Some(ref path) = entry.exec_path {
            let path_str = path.to_string_lossy();
            if !path_str.is_empty() && !path_str.contains("://") && !path.exists() {
                if let Some(tx) = self
                    .rescan_tx
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                {
                    let _ = tx.try_send(());
                }
                return CoreError::Other(format!(
                    "「{}」の実行ファイルが見つかりません。一覧を再スキャンします。",
                    entry.name
                ));
            }
        }
        CoreError::Other(format!("「{}」の起動に失敗しました: {err}", entry.name))
    }
}

impl Provider for AppProvider {
    fn id(&self) -> &'static str {
        "apps"
    }

    fn search(&self, query: &str, ctx: &SearchContext) -> Vec<SearchItem> {
        let start = Instant::now();

        let apps = Arc::clone(&self.apps.read().unwrap_or_else(|e| e.into_inner()));
        let usage = Arc::clone(&self.usage.read().unwrap_or_else(|e| e.into_inner()));
        let affinity = Arc::clone(
            &self
                .query_affinity
                .read()
                .unwrap_or_else(|e| e.into_inner()),
        );
        let search_cfg = Arc::clone(&self.search_config.read().unwrap_or_else(|e| e.into_inner()));

        let opts = SearchOptions {
            query_affinity: Some(&affinity),
            aliases: Some(&search_cfg.aliases),
            pinned_apps: &search_cfg.pinned_apps,
            excluded_apps: &search_cfg.excluded_apps,
        };

        let results = {
            let mut engine_guard = self.engine.lock().unwrap_or_else(|e| e.into_inner());
            engine_guard.search_apps_with_options(query, &apps, &usage, opts, ctx, &self.icons_dir)
        };
        let elapsed = start.elapsed();

        tracing::debug!(
            provider = "apps",
            query_len = query.len(),
            candidates = apps.len(),
            results = results.len(),
            elapsed_us = elapsed.as_micros() as u64,
            "completed app search"
        );

        results
    }

    fn execute(&self, item_id: &str, action_id: &str) -> Result<ExecuteOutcome, CoreError> {
        self.execute_with_query(item_id, action_id, "")
    }

    fn execute_with_query(
        &self,
        item_id: &str,
        action_id: &str,
        query: &str,
    ) -> Result<ExecuteOutcome, CoreError> {
        let Some(entry) = self.find_app(item_id) else {
            return Err(CoreError::NotFound(format!("app not found: {item_id}")));
        };

        tracing::info!(
            item_id = %entry.id,
            app_name = %entry.name,
            action_id,
            "executing app action"
        );

        match action_id {
            ACTION_LAUNCH | ACTION_LAUNCH_ELEVATED => {
                let elevated = action_id == ACTION_LAUNCH_ELEVATED;
                if let Err(err) = self.launcher.launch(&entry, elevated) {
                    tracing::error!(item_id = %entry.id, action_id, error = %err, "launch failed");
                    return Err(self.handle_launch_failure(&entry, err));
                }
                self.record_launch(item_id);
                if !query.trim().is_empty() {
                    self.record_query_affinity(query, item_id);
                }
                Ok(ExecuteOutcome::CloseWindow)
            }
            ACTION_OPEN_DIR => {
                self.launcher
                    .open_install_dir(&entry)
                    .map_err(|err| CoreError::Other(format!("「{}」のフォルダを開けませんでした: {err}", entry.name)))?;
                Ok(ExecuteOutcome::CloseWindow)
            }
            ACTION_COPY_PATH => {
                let path_str = entry
                    .exec_path
                    .as_ref()
                    .or(entry.shortcut_path.as_ref())
                    .map(|p| p.to_string_lossy().into_owned())
                    .or_else(|| entry.aumid.clone())
                    .ok_or_else(|| {
                        CoreError::Other(format!("「{}」にはコピー可能なパスがありません。", entry.name))
                    })?;
                self.launcher
                    .set_clipboard_text(&path_str)
                    .map_err(|err| CoreError::Other(format!("パスのコピーに失敗しました: {err}")))?;
                Ok(ExecuteOutcome::CloseWindow)
            }
            other => Err(CoreError::InvalidAction(format!(
                "unsupported action '{other}' for provider 'apps'"
            ))),
        }
    }
}

/// 電卓・基数変換・単位換算を提供するビルトイン `Provider` (`id = "calc"`)。
pub struct CalcProvider {
    launcher: Arc<dyn AppLauncher>,
}

impl CalcProvider {
    pub fn new(launcher: Arc<dyn AppLauncher>) -> Self {
        Self { launcher }
    }
}

impl Provider for CalcProvider {
    fn id(&self) -> &'static str {
        "calc"
    }

    fn search(&self, query: &str, _ctx: &SearchContext) -> Vec<SearchItem> {
        let Some(res) = evaluate_expression(query) else {
            return Vec::new();
        };

        vec![SearchItem {
            id: format!("calc:{}", res.raw_value),
            provider_id: "calc".to_string(),
            title: format!("= {}", res.display_value),
            subtitle: Some(res.subtitle),
            icon: None,
            score: u32::MAX - 10,
            actions: vec![
                Action {
                    id: "copy".to_string(),
                    label: "結果をコピー".to_string(),
                },
                    Action {
                        id: "copy_formatted".to_string(),
                        label: "表示形式でコピー".to_string(),
                    },
                    Action {
                        id: "continue_calc".to_string(),
                        label: "この値で計算を続ける".to_string(),
                    },
                Action {
                    id: "update_query".to_string(),
                    label: "計算を続ける".to_string(),
                },
            ],
        }]
    }

    fn execute(&self, item_id: &str, action_id: &str) -> Result<ExecuteOutcome, CoreError> {
        let Some(raw_value) = item_id.strip_prefix("calc:") else {
            return Err(CoreError::NotFound(format!("not a calc item: {item_id}")));
        };

        match action_id {
            "copy" | ACTION_LAUNCH => {
                self.launcher
                    .set_clipboard_text(raw_value)
                    .map_err(|err| CoreError::Other(format!("結果のコピーに失敗しました: {err}")))?;
                Ok(ExecuteOutcome::CloseWindow)
            }
            "update_query" => Ok(ExecuteOutcome::UpdateQuery(raw_value.to_string())),
            other => Err(CoreError::InvalidAction(format!(
                "unsupported action '{other}' for provider 'calc'"
            ))),
        }
    }
}

/// 外部クレートを使わず UTF-8 バイトごとに `%XX` パーセントエンコードを行う。
pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 3);
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn current_unix_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

const RECOGNIZED_TLDS: &[&str] = &[
    "local", "lan", "internal", "home", "corp", "tokyo", "jp",
    "com", "jp", "org", "net", "io", "dev", "app", "co", "edu", "gov", "me", "ai", "tv", "info",
    "biz", "xyz", "tech", "cloud", "gg", "sh", "rs", "uk", "de", "fr", "ca", "au", "us",
];

fn detect_direct_url(trimmed: &str) -> Option<String> {
    if let Some(u) = detect_lan_or_localhost_url(trimmed) {
        return Some(u);
    }
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if let Some(rest) = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
    {
        if !rest.is_empty() {
            return Some(trimmed.to_string());
        }
        return None;
    }

    if lower == "localhost"
        || lower.starts_with("localhost:")
        || lower.starts_with("localhost/")
        || lower.starts_with("127.0.0.1:")
        || lower.starts_with("127.0.0.1/")
    {
        return Some(format!("http://{trimmed}"));
    }

    if trimmed.starts_with('>') || trimmed.starts_with('=') {
        return None;
    }

    let host_port = trimmed.split(['/', '?', '#']).next()?;
    let host = host_port.split(':').next()?;
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return None;
    }
    for label in &labels {
        if label.is_empty()
            || label.starts_with('-')
            || label.ends_with('-')
            || !label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        {
            return None;
        }
    }
    let tld = labels.last()?.to_ascii_lowercase();
    if RECOGNIZED_TLDS.contains(&tld.as_str()) {
        Some(format!("https://{trimmed}"))
    } else {
        None
    }
}

fn detect_prefix_search(trimmed: &str) -> Option<(&'static str, String, String)> {
    let (prefix, rest) = trimmed.split_once(char::is_whitespace)?;
    let q = rest.trim();
    if q.is_empty() {
        return None;
    }
    let enc = percent_encode(q);
    match prefix.to_ascii_lowercase().as_str() {
        "g" => Some(("Google", q.to_string(), format!("https://www.google.com/search?q={enc}"))),
        "gh" => Some(("GitHub", q.to_string(), format!("https://github.com/search?q={enc}"))),
        "yt" => Some(("YouTube", q.to_string(), format!("https://www.youtube.com/results?search_query={enc}"))),
        "ddg" => Some(("DuckDuckGo", q.to_string(), format!("https://duckduckgo.com/?q={enc}"))),
        _ => None,
    }
}

/// URL 直接オープン・プレフィックス Web 検索・フォールバック検索を担う `Provider` (`id = "web"`)。
pub struct WebProvider {
    launcher: Arc<dyn AppLauncher>,
    web_fallback: Arc<AtomicBool>,

    custom_engines: std::sync::RwLock<(std::collections::BTreeMap<String, String>, String)>,
}

impl WebProvider {
    pub fn new(launcher: Arc<dyn AppLauncher>, web_fallback: Arc<AtomicBool>) -> Self {
        Self {
            launcher,
            custom_engines: std::sync::RwLock::new((std::collections::BTreeMap::new(), kasumi_core::DEFAULT_WEB_SEARCH_URL.to_string())),
            web_fallback,
        }
    }

    pub fn set_web_fallback(&self, enabled: bool) {
        self.web_fallback.store(enabled, Ordering::Relaxed);
    }

    /// Updates custom `[web_engines]` and `default_web_url` from hot-reloaded `Config`.
    pub fn update_web_settings(
        &self,
        engines: std::collections::BTreeMap<String, String>,
        default_url: String,
    ) {
        if let Ok(mut guard) = self.custom_engines.write() {
            *guard = (engines, default_url);
        }
    }
}

impl Provider for WebProvider {
    fn id(&self) -> &'static str {
        "web"
    }

    fn search(&self, query: &str, _ctx: &SearchContext) -> Vec<SearchItem> {
        if let Ok(guard) = self.custom_engines.read() {
            if !guard.0.is_empty() {
                if let Some(item) = match_custom_web_engine(query, &guard.0) {
                    return vec![item];
                }
            }
        }
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }

        if let Some(url) = detect_direct_url(trimmed) {
            return vec![SearchItem {
                id: format!("web:url:{url}"),
                provider_id: "web".to_string(),
                title: format!("URL を開く: {trimmed}"),
                subtitle: Some(url),
                icon: None,
                score: u32::MAX - 50,
                actions: vec![
                    Action {
                        id: "open".to_string(),
                        label: "ブラウザで開く".to_string(),
                    },
                    Action {
                        id: "copy".to_string(),
                        label: "URL をコピー".to_string(),
                    },
                ],
            }];
        }

        if let Some((engine_name, q, url)) = detect_prefix_search(trimmed) {
            return vec![SearchItem {
                id: format!("web:url:{url}"),
                provider_id: "web".to_string(),
                title: format!("{engine_name} で「{q}」を検索"),
                subtitle: Some(url),
                icon: None,
                score: u32::MAX - 40,
                actions: vec![
                    Action {
                        id: "open".to_string(),
                        label: "ブラウザで検索".to_string(),
                    },
                    Action {
                        id: "copy".to_string(),
                        label: "URL をコピー".to_string(),
                    },
                ],
            }];
        }

        if self.web_fallback.load(Ordering::Relaxed)
            && !trimmed.starts_with('>')
            && !trimmed.starts_with('＞')
            && !trimmed.starts_with('=')
            && !trimmed.starts_with('＝')
        {
            let tpl = self.custom_engines.read().map(|g| g.1.clone()).unwrap_or_else(|_| kasumi_core::DEFAULT_WEB_SEARCH_URL.to_string());
            let enc = percent_encode(trimmed);
            let url = if tpl.contains("{query}") { tpl.replace("{query}", &enc) } else { format!("{tpl}{enc}") };
            return vec![SearchItem {
                id: format!("web:url:{url}"),
                provider_id: "web".to_string(),
                title: format!("Web で「{trimmed}」を検索"),
                subtitle: Some("Google 検索を既定のブラウザで開く".to_string()),
                icon: None,
                score: 1,
                actions: vec![
                    Action {
                        id: "open".to_string(),
                        label: "ブラウザで検索".to_string(),
                    },
                    Action {
                        id: "copy".to_string(),
                        label: "URL をコピー".to_string(),
                    },
                ],
            }];
        }

        Vec::new()
    }

    fn execute(&self, item_id: &str, action_id: &str) -> Result<ExecuteOutcome, CoreError> {
        let Some(url) = item_id.strip_prefix("web:url:") else {
            return Err(CoreError::NotFound(format!("not a web item: {item_id}")));
        };

        match action_id {
            "open" | ACTION_LAUNCH => {
                self.launcher
                    .open_url_or_path(url)
                    .map_err(|err| CoreError::Other(format!("URL を開けませんでした: {err}")))?;
                Ok(ExecuteOutcome::CloseWindow)
            }
            "copy" => {
                self.launcher
                    .set_clipboard_text(url)
                    .map_err(|err| CoreError::Other(format!("URL のコピーに失敗しました: {err}")))?;
                Ok(ExecuteOutcome::CloseWindow)
            }
            other => Err(CoreError::InvalidAction(format!(
                "unsupported action '{other}' for provider 'web'"
            ))),
        }
    }
}

/// `SystemProvider` からデーモン本体へ送られる制御コマンド。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SystemCommand {
    OpenSettings,
    OpenConfig,
    ReloadConfig,
    RebuildIndex,
    ToggleAutostart,
    CheckUpdate,
    ApplyUpdate,
    Quit,
}

struct SystemCommandDef {
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    action_label: &'static str,
    prefix_keywords: &'static [&'static str],
    plain_keywords: &'static [&'static str],
}

const APPLY_UPDATE_PREFIX_KEYWORDS: &[&str] = &[
    "update",
    "apply update",
    "upgrade",
    "アップデート",
    "更新",
    "再起動",
    "あっぷでーと",
    "こうしん",
];

const APPLY_UPDATE_PLAIN_KEYWORDS: &[&str] = &["update", "アップデート", "更新"];

const SYSTEM_COMMANDS: &[SystemCommandDef] = &[
    SystemCommandDef {
        id: "system:check_update",
        title: "Kasumi: アップデートを確認",
        subtitle: "GitHub Releases の最新バージョンを確認します",
        action_label: "アップデートを確認",
        prefix_keywords: &[
            "check update",
            "update",
            "アップデート",
            "アップデートを確認",
            "更新",
            "あっぷでーと",
            "こうしん",
        ],
        plain_keywords: &[
            "アップデートを確認",
            "アップデート確認",
            "check update",
            "kasumi update",
            "kasumi アップデート",
        ],
    },
    SystemCommandDef {
        id: "system:open_settings",
        title: "Kasumi: 設定を開く (GUI)",
        subtitle: "設定ウィンドウを開いてホットキーや外観を変更します",
        action_label: "設定を開く",
        prefix_keywords: &[
            "settings",
            "preferences",
            "config",
            "設定",
            "設定を開く",
            "せってい",
        ],
        plain_keywords: &[
            "kasumi 設定",
            "設定を開く",
            "kasumi settings",
            "preferences",
        ],
    },
    SystemCommandDef {
        id: "system:open_config",
        title: "Kasumi: 設定ファイルを開く (config.toml)",
        subtitle: "config.toml をテキストエディタで編集します",
        action_label: "設定ファイルを開く",
        prefix_keywords: &["open config", "config", "config.toml", "設定ファイルを開く", "せってい"],
        plain_keywords: &["設定ファイル", "kasumi 設定", "config.toml"],
    },
    SystemCommandDef {
        id: "system:reload_config",
        title: "Kasumi: 設定を再読み込み",
        subtitle: "config.toml の変更を即座に反映します",
        action_label: "再読み込み",
        prefix_keywords: &["reload config", "reload", "設定を再読み込み", "再読み込み", "りろーど"],
        plain_keywords: &["設定を再読み込み", "設定再読み込み", "reload config"],
    },
    SystemCommandDef {
        id: "system:rebuild_index",
        title: "Kasumi: アプリ一覧を再スキャン (インデックス再構築)",
        subtitle: "スタートメニューと追加フォルダを再走査します",
        action_label: "再スキャン",
        prefix_keywords: &["rebuild index", "rescan", "reindex", "再スキャン", "インデックス", "さいすきゃん"],
        plain_keywords: &["再スキャン", "インデックス", "rebuild index", "rescan"],
    },
    SystemCommandDef {
        id: "system:toggle_autostart",
        title: "Kasumi: 自動起動の切り替え",
        subtitle: "OS ログイン時の自動起動設定を切り替えます",
        action_label: "自動起動を切り替え",
        prefix_keywords: &["autostart", "startup", "自動起動", "じどうきどう"],
        plain_keywords: &["自動起動", "autostart"],
    },
    SystemCommandDef {
        id: "system:lock",
        title: "システム: 画面をロック",
        subtitle: "PC をロック画面に切り替えます",
        action_label: "画面をロック",
        prefix_keywords: &["lock", "lock screen", "画面をロック", "ろっく"],
        plain_keywords: &["画面をロック", "画面ロック", "lock screen"],
    },
    SystemCommandDef {
        id: "system:sleep",
        title: "システム: スリープ",
        subtitle: "PC をスリープ状態にします（Enter で確認）",
        action_label: "スリープ確認へ",
        prefix_keywords: &["sleep", "suspend", "スリープ", "すりーぷ"],
        plain_keywords: &["スリープ", "system sleep"],
    },
    SystemCommandDef {
        id: "system:quit",
        title: "Kasumi: 終了",
        subtitle: "常駐デーモンと UI を終了します",
        action_label: "終了",
        prefix_keywords: &["quit", "exit", "終了", "しゅうりょう"],
        plain_keywords: &["kasumi 終了", "kasumiを終了"],
    },
];

/// Kasumi 内部操作および OS 電源/ロック操作を提供する `Provider` (`id = "system"`)。
pub struct SystemProvider {
    cmd_tx: mpsc::Sender<SystemCommand>,
    launcher: Arc<dyn AppLauncher>,
    available_update: Arc<RwLock<Option<kasumi_core::ReleaseInfo>>>,
}

impl SystemProvider {
    pub fn new(cmd_tx: mpsc::Sender<SystemCommand>, launcher: Arc<dyn AppLauncher>) -> Self {
        Self::with_available_update(cmd_tx, launcher, Arc::new(RwLock::new(None)))
    }

    pub fn with_available_update(
        cmd_tx: mpsc::Sender<SystemCommand>,
        launcher: Arc<dyn AppLauncher>,
        available_update: Arc<RwLock<Option<kasumi_core::ReleaseInfo>>>,
    ) -> Self {
        Self {
            cmd_tx,
            launcher,
            available_update,
        }
    }

    pub fn set_available_update(&self, release: Option<kasumi_core::ReleaseInfo>) {
        let mut guard = self
            .available_update
            .write()
            .unwrap_or_else(|e| e.into_inner());
        *guard = release;
    }

    fn build_apply_update_item(rel: &kasumi_core::ReleaseInfo, score: u32) -> SearchItem {
        SearchItem {
            id: "system:apply_update".to_string(),
            provider_id: "system".to_string(),
            title: format!("Kasumi: v{} にアップデートして再起動", rel.version),
            subtitle: Some("SHA-256 検証付きでダウンロード・自動更新します".to_string()),
            icon: None,
            score,
            actions: vec![
                Action {
                    id: "apply".to_string(),
                    label: "更新して再起動".to_string(),
                },
                Action {
                    id: "open_notes".to_string(),
                    label: "リリースノートを開く".to_string(),
                },
            ],
        }
    }

    fn build_item(def: &SystemCommandDef, score: u32) -> SearchItem {
        SearchItem {
            id: def.id.to_string(),
            provider_id: "system".to_string(),
            title: def.title.to_string(),
            subtitle: Some(def.subtitle.to_string()),
            icon: None,
            score,
            actions: vec![Action {
                id: "run".to_string(),
                label: def.action_label.to_string(),
            }],
        }
    }
}

impl Provider for SystemProvider {
    fn id(&self) -> &'static str {
        "system"
    }

    fn search(&self, query: &str, _ctx: &SearchContext) -> Vec<SearchItem> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }

        if let Some(rest) = trimmed.strip_prefix('>').or_else(|| trimmed.strip_prefix('＞')) {
            let sub = rest.trim();
            if sub.eq_ignore_ascii_case("confirm:sleep") {
                return vec![SearchItem {
                    id: "system:confirm_sleep".to_string(),
                    provider_id: "system".to_string(),
                    title: "確認: PC をスリープしますか？（もう一度 Enter で実行）".to_string(),
                    subtitle: Some("Esc でキャンセル".to_string()),
                    icon: None,
                    score: u32::MAX - 5,
                    actions: vec![Action {
                        id: "run".to_string(),
                        label: "スリープを実行".to_string(),
                    }],
                }];
            }

            let available = self
                .available_update
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone();

            if sub.is_empty() {
                let mut out = Vec::with_capacity(SYSTEM_COMMANDS.len() + 1);
                if let Some(ref rel) = available {
                    out.push(Self::build_apply_update_item(rel, u32::MAX - 20));
                }
                out.extend(
                    SYSTEM_COMMANDS
                        .iter()
                        .map(|def| Self::build_item(def, u32::MAX - 30)),
                );
                return out;
            }

            let key = normalize_query_key(sub);
            let romaji = romaji_to_hiragana(&key);
            let mut out = Vec::new();
            if let Some(ref rel) = available {
                let apply_item = Self::build_apply_update_item(rel, u32::MAX - 20);
                let title_norm = normalize_query_key(&apply_item.title);
                let matched = title_norm.contains(&key)
                    || romaji.as_ref().is_some_and(|r| title_norm.contains(r))
                    || APPLY_UPDATE_PREFIX_KEYWORDS.iter().any(|kw| {
                        let kw_norm = normalize_query_key(kw);
                        kw_norm.contains(&key)
                            || romaji.as_ref().is_some_and(|r| kw_norm.contains(r))
                    });
                if matched {
                    out.push(apply_item);
                }
            }
            out.extend(
                SYSTEM_COMMANDS
                    .iter()
                    .filter(|def| {
                        let title_norm = normalize_query_key(def.title);
                        title_norm.contains(&key)
                            || romaji.as_ref().is_some_and(|r| title_norm.contains(r))
                            || def.prefix_keywords.iter().any(|kw| {
                                let kw_norm = normalize_query_key(kw);
                                kw_norm.contains(&key)
                                    || romaji.as_ref().is_some_and(|r| kw_norm.contains(r))
                            })
                    })
                    .map(|def| Self::build_item(def, u32::MAX - 30)),
            );
            return out;
        }

        let key = normalize_query_key(trimmed);
        if key.chars().count() < 2 {
            return Vec::new();
        }
        let romaji = romaji_to_hiragana(&key);
        let available = self
            .available_update
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        let mut out = Vec::new();
        if let Some(ref rel) = available {
            let matched = APPLY_UPDATE_PLAIN_KEYWORDS.iter().any(|kw| {
                let kw_norm = normalize_query_key(kw);
                key.contains(&kw_norm)
                    || (key.chars().count() >= 3 && kw_norm.contains(&key))
                    || romaji.as_ref().is_some_and(|r| {
                        r.contains(&kw_norm) || (r.chars().count() >= 3 && kw_norm.contains(r))
                    })
            });
            if matched {
                out.push(Self::build_apply_update_item(rel, 220));
            }
        }

        out.extend(
            SYSTEM_COMMANDS
                .iter()
                .filter(|def| {
                    def.plain_keywords.iter().any(|kw| {
                        let kw_norm = normalize_query_key(kw);
                        key.contains(&kw_norm)
                            || (key.chars().count() >= 3 && kw_norm.contains(&key))
                            || romaji.as_ref().is_some_and(|r| {
                                r.contains(&kw_norm)
                                    || (r.chars().count() >= 3 && kw_norm.contains(r))
                            })
                    })
                })
                .map(|def| Self::build_item(def, 140)),
        );
        out
    }

    fn execute(&self, item_id: &str, action_id: &str) -> Result<ExecuteOutcome, CoreError> {
        self.execute_with_query(item_id, action_id, "")
    }

    fn execute_with_query(
        &self,
        item_id: &str,
        action_id: &str,
        query: &str,
    ) -> Result<ExecuteOutcome, CoreError> {
        if !item_id.starts_with("system:") {
            return Err(CoreError::NotFound(format!("not a system item: {item_id}")));
        }

        let send_cmd = |cmd: SystemCommand| -> Result<ExecuteOutcome, CoreError> {
            self.cmd_tx
                .try_send(cmd)
                .map_err(|_| CoreError::Other("システムコマンドの送信に失敗しました".to_string()))?;
            Ok(ExecuteOutcome::CloseWindow)
        };

        if item_id == "system:apply_update" {
            return match action_id {
                "apply" | "run" | ACTION_LAUNCH => send_cmd(SystemCommand::ApplyUpdate),
                "open_notes" => {
                    let url = self
                        .available_update
                        .read()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                        .map(|r| r.html_url.clone())
                        .ok_or_else(|| {
                            CoreError::NotFound("利用可能なアップデート情報がありません".to_string())
                        })?;
                    self.launcher
                        .open_url_or_path(&url)
                        .map_err(|e| CoreError::Other(format!("リリースノートを開けませんでした: {e}")))?;
                    Ok(ExecuteOutcome::CloseWindow)
                }
                _ => Err(CoreError::InvalidAction(format!(
                    "unsupported action '{action_id}' for provider 'system'"
                ))),
            };
        }

        if !matches!(action_id, "run" | ACTION_LAUNCH) {
            return Err(CoreError::InvalidAction(format!(
                "unsupported action '{action_id}' for provider 'system'"
            )));
        }

        let is_confirmed_sleep = query
            .trim()
            .strip_prefix('>')
            .or_else(|| query.trim().strip_prefix('＞'))
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("confirm:sleep"));

        match item_id {
            "system:check_update" => send_cmd(SystemCommand::CheckUpdate),
            "system:open_settings" => send_cmd(SystemCommand::OpenSettings),
            "system:open_config" => send_cmd(SystemCommand::OpenConfig),
            "system:reload_config" => send_cmd(SystemCommand::ReloadConfig),
            "system:rebuild_index" => send_cmd(SystemCommand::RebuildIndex),
            "system:toggle_autostart" => send_cmd(SystemCommand::ToggleAutostart),
            "system:quit" => send_cmd(SystemCommand::Quit),
            "system:lock" => {
                self.launcher
                    .lock_workstation()
                    .map_err(|e| CoreError::Other(format!("画面のロックに失敗しました: {e}")))?;
                Ok(ExecuteOutcome::CloseWindow)
            }
            "system:sleep" if !is_confirmed_sleep => {
                Ok(ExecuteOutcome::UpdateQuery(">confirm:sleep".to_string()))
            }
            "system:sleep" | "system:confirm_sleep" => {
                self.launcher
                    .sleep_system()
                    .map_err(|e| CoreError::Other(format!("スリープの実行に失敗しました: {e}")))?;
                Ok(ExecuteOutcome::CloseWindow)
            }
            _ => Err(CoreError::NotFound(format!("unknown system item: {item_id}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kasumi_core::model::AppSource;
    use kasumi_platform::PlatformError;

    #[derive(Default)]
    struct MockLauncher {
        launched: Mutex<Vec<(String, bool)>>,
        opened_dirs: Mutex<Vec<String>>,
        opened_urls: Mutex<Vec<String>>,
        clipboard: Mutex<Option<String>>,
        slept: AtomicBool,
        fail_launch: AtomicBool,
    }

    impl AppLauncher for MockLauncher {
        fn launch(&self, entry: &AppEntry, elevated: bool) -> Result<(), PlatformError> {
            if self.fail_launch.load(Ordering::SeqCst) {
                return Err(PlatformError::Os("file missing".to_string()));
            }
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
        fn open_url_or_path(&self, target: &str) -> Result<(), PlatformError> {
            self.opened_urls.lock().unwrap().push(target.to_string());
            Ok(())
        }
        fn set_clipboard_text(&self, text: &str) -> Result<(), PlatformError> {
            *self.clipboard.lock().unwrap() = Some(text.to_string());
            Ok(())
        }
        fn sleep_system(&self) -> Result<(), PlatformError> {
            self.slept.store(true, Ordering::SeqCst);
            Ok(())
        }
    }

    fn sample_app(id: &str, name: &str, path: &str) -> AppEntry {
        AppEntry {
            id: id.to_string(),
            name: name.to_string(),
            alt_names: vec![],
            exec_path: Some(PathBuf::from(path)),
            launch_args: None,
            working_dir: None,
            aumid: None,
            icon_hash: None,
            source: AppSource::StartMenu,
            updated_at: 1_700_000_000,
            shortcut_path: None,
        }
    }

    #[test]
    fn app_provider_affinity_copy_path_and_stale_rescan() {
        let db = Arc::new(Mutex::new(Database::open_in_memory().unwrap()));
        let launcher = Arc::new(MockLauncher::default());
        let (rescan_tx, mut rescan_rx) = mpsc::channel(2);

        let provider = AppProvider::new(
            vec![
                sample_app("code_a", "Code Alpha", "/nonexistent/code_alpha.exe"),
                sample_app("code_b", "Code Beta", "/nonexistent/code_beta.exe"),
            ],
            HashMap::new(),
            Arc::clone(&db),
            launcher.clone(),
            PathBuf::from("/tmp/icons"),
        );
        provider.set_rescan_sender(rescan_tx);

        // Copy path action
        let out = provider
            .execute_with_query("code_b", ACTION_COPY_PATH, "code")
            .unwrap();
        assert_eq!(out, ExecuteOutcome::CloseWindow);
        assert_eq!(
            launcher.clipboard.lock().unwrap().as_deref(),
            Some("/nonexistent/code_beta.exe")
        );

        // Launch with query affinity learning -> code_b outranks code_a for "code"
        for _ in 0..3 {
            provider
                .execute_with_query("code_b", ACTION_LAUNCH, "code")
                .unwrap();
        }
        let items = provider.search("code", &SearchContext::default());
        assert_eq!(items[0].id, "code_b");

        // Stale binary detection triggers rescan + Japanese error
        launcher.fail_launch.store(true, Ordering::SeqCst);
        let err = provider
            .execute_with_query("code_a", ACTION_LAUNCH, "code")
            .unwrap_err();
        assert!(err.to_string().contains("再スキャン"));
        assert!(rescan_rx.try_recv().is_ok());
    }

    #[test]
    fn calc_web_and_system_providers_work() {
        let launcher = Arc::new(MockLauncher::default());
        let calc = CalcProvider::new(launcher.clone());
        let c_items = calc.search("2 + 3 * 4", &SearchContext::default());
        assert_eq!(c_items.len(), 1);
        assert_eq!(c_items[0].id, "calc:14");
        assert_eq!(
            calc.execute("calc:14", "update_query").unwrap(),
            ExecuteOutcome::UpdateQuery("14".to_string())
        );

        let web = WebProvider::new(launcher.clone(), Arc::new(AtomicBool::new(true)));
        assert_eq!(
            web.search("github.com", &SearchContext::default())[0].score,
            u32::MAX - 50
        );
        assert_eq!(
            web.search("gh kasumi", &SearchContext::default())[0].score,
            u32::MAX - 40
        );
        assert_eq!(
            web.search("rust async", &SearchContext::default())[0].score,
            1
        );

        let (sys_tx, mut sys_rx) = mpsc::channel(4);
        let sys = SystemProvider::new(sys_tx, launcher.clone());
        assert!(sys.search(">re", &SearchContext::default()).len() >= 2);
        assert!(!sys.search("スリープ", &SearchContext::default()).is_empty());
        assert_eq!(
            sys.execute_with_query("system:sleep", "run", ">sleep").unwrap(),
            ExecuteOutcome::UpdateQuery(">confirm:sleep".to_string())
        );
        assert_eq!(
            sys.execute_with_query("system:confirm_sleep", "run", ">confirm:sleep")
                .unwrap(),
            ExecuteOutcome::CloseWindow
        );
        assert!(launcher.slept.load(Ordering::SeqCst));
        sys.execute_with_query("system:reload_config", "run", ">reload")
            .unwrap();
        assert_eq!(sys_rx.try_recv().ok(), Some(SystemCommand::ReloadConfig));
    }

    #[test]
    fn system_provider_check_and_apply_update_commands() {
        let launcher = Arc::new(MockLauncher::default());
        let (sys_tx, mut sys_rx) = mpsc::channel(8);
        let available = Arc::new(RwLock::new(None));
        let sys = SystemProvider::with_available_update(sys_tx, launcher.clone(), available.clone());

        // Without available update: `> update` shows check_update, not apply_update
        let items = sys.search("> update", &SearchContext::default());
        assert!(items.iter().any(|i| i.id == "system:check_update"));
        assert!(!items.iter().any(|i| i.id == "system:apply_update"));

        assert_eq!(
            sys.execute("system:check_update", "run").unwrap(),
            ExecuteOutcome::CloseWindow
        );
        assert_eq!(sys_rx.try_recv().ok(), Some(SystemCommand::CheckUpdate));

        // With available update: top of `>` palette and matches "update" / "アップデート" / "更新"
        *available.write().unwrap() = Some(kasumi_core::ReleaseInfo {
            version: "0.3.0".to_string(),
            tag_name: "v0.3.0".to_string(),
            html_url: "https://github.com/misty-swan/kasumi/releases/tag/v0.3.0".to_string(),
            installer_url: None,
            portable_zip_url: None,
            checksums_url: None,
        });

        let root_palette = sys.search(">", &SearchContext::default());
        assert_eq!(root_palette[0].id, "system:apply_update");
        assert_eq!(
            root_palette[0].title,
            "Kasumi: v0.3.0 にアップデートして再起動"
        );
        assert_eq!(root_palette[0].actions.len(), 2);
        assert_eq!(root_palette[0].actions[0].id, "apply");
        assert_eq!(root_palette[0].actions[1].id, "open_notes");

        for q in ["> update", "update", "アップデート", "更新"] {
            let found = sys.search(q, &SearchContext::default());
            assert_eq!(found[0].id, "system:apply_update", "query={q}");
        }

        assert_eq!(
            sys.execute("system:apply_update", "apply").unwrap(),
            ExecuteOutcome::CloseWindow
        );
        assert_eq!(sys_rx.try_recv().ok(), Some(SystemCommand::ApplyUpdate));

        assert_eq!(
            sys.execute("system:apply_update", "open_notes").unwrap(),
            ExecuteOutcome::CloseWindow
        );
        assert_eq!(
            launcher.opened_urls.lock().unwrap().as_slice(),
            &["https://github.com/misty-swan/kasumi/releases/tag/v0.3.0".to_string()]
        );
    }

    #[test]
    fn system_provider_open_settings_and_open_config_coexist() {
        let launcher = Arc::new(MockLauncher::default());
        let (sys_tx, mut sys_rx) = mpsc::channel(8);
        let sys = SystemProvider::new(sys_tx, launcher);

        for q in ["> settings", "> 設定", "> preferences"] {
            let items = sys.search(q, &SearchContext::default());
            assert!(
                items.iter().any(|i| i.id == "system:open_settings"),
                "expected system:open_settings for query {q}"
            );
        }

        let cfg_items = sys.search("> config", &SearchContext::default());
        assert!(cfg_items.iter().any(|i| i.id == "system:open_settings"));
        assert!(cfg_items.iter().any(|i| i.id == "system:open_config"));

        assert_eq!(
            sys.execute("system:open_settings", "run").unwrap(),
            ExecuteOutcome::CloseWindow
        );
        assert_eq!(sys_rx.try_recv().ok(), Some(SystemCommand::OpenSettings));

        assert_eq!(
            sys.execute("system:open_config", "run").unwrap(),
            ExecuteOutcome::CloseWindow
        );
        assert_eq!(sys_rx.try_recv().ok(), Some(SystemCommand::OpenConfig));
    }
}


fn detect_lan_or_localhost_url(query: &str) -> Option<String> {
    let trimmed = query.trim();
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return None;
    }
    let host_port = trimmed.split('/').next().unwrap_or("");
    let (host, port_str) = host_port.split_once(':')?;
    let _port: u16 = port_str.parse().ok()?;
    if host.eq_ignore_ascii_case("localhost") {
        return Some(format!("http://{trimmed}"));
    }
    let octets: Vec<&str> = host.split('.').collect();
    if octets.len() == 4 && octets.iter().all(|o| o.parse::<u8>().is_ok()) {
        return Some(format!("http://{trimmed}"));
    }
    if !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'))
    {
        return Some(format!("http://{trimmed}"));
    }
    None
}


fn encode_uri_query_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() * 3);
    for &b in raw.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

fn match_custom_web_engine(
    query: &str,
    engines: &std::collections::BTreeMap<String, String>,
) -> Option<SearchItem> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return None;
    }
    let clean = trimmed.strip_prefix('>').map(str::trim).unwrap_or(trimmed);
    // 1. `<prefix> <terms>` for `{query}` search templates
    if let Some((prefix, rest)) = clean.split_once(char::is_whitespace) {
        let key = prefix.trim().to_lowercase();
        let terms = rest.trim();
        if !terms.is_empty() {
            if let Some(tpl) = engines.get(&key) {
                if tpl.contains("{query}") {
                    let target_url = tpl.replace("{query}", &encode_uri_query_component(terms));
                    return Some(SearchItem {
                        id: format!("web:{target_url}"),
                        provider_id: "web".to_string(),
                        title: format!("{key}: 「{terms}」を検索"),
                        subtitle: Some(target_url),
                        icon: None,
                        score: u32::MAX - 25,
                        actions: vec![Action {
                            id: ACTION_LAUNCH.to_string(),
                            label: "ブラウザで開く".to_string(),
                        }],
                    });
                }
            }
        }
    }
    // 2. Fixed quicklink (without `{query}`) on exact key match
    let key_exact = clean.to_lowercase();
    if let Some(target) = engines.get(&key_exact) {
        if !target.contains("{query}") {
            return Some(SearchItem {
                id: format!("web:{target}"),
                provider_id: "web".to_string(),
                title: format!("クイックリンク: {key_exact}"),
                subtitle: Some(target.clone()),
                icon: None,
                score: u32::MAX - 26,
                actions: vec![Action {
                    id: ACTION_LAUNCH.to_string(),
                    label: "開く".to_string(),
                }],
            });
        }
    }
    None
}
