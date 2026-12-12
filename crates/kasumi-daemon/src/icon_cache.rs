//! アプリケーションアイコンの抽出・SHA-256 PNG キャッシュ管理（`IconCacheManager`）。

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use kasumi_core::db::Database;
use kasumi_core::model::AppEntry;
use kasumi_platform::IconExtractor;
use sha2::{Digest, Sha256};

use crate::provider::AppProvider;

/// 抽出・保存するアイコンの既定サイズ（64x64 px）。
pub const DEFAULT_ICON_SIZE: u32 = 64;

struct SyncGuard<'a>(&'a AtomicBool);

impl Drop for SyncGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// `%LOCALAPPDATA%\kasumi\icons\<sha256_hex>.png` に PNG アイコンをキャッシュし、
/// SQLite と `AppProvider` のインメモリキャッシュを同期するマネージャー。
pub struct IconCacheManager {
    icons_dir: PathBuf,
    extractor: Arc<dyn IconExtractor>,
    db: Arc<Mutex<Database>>,
    provider: Arc<AppProvider>,
    icon_size: u32,
    sync_in_progress: AtomicBool,
}

impl IconCacheManager {
    /// 新しい `IconCacheManager` を生成する。
    pub fn new(
        icons_dir: PathBuf,
        extractor: Arc<dyn IconExtractor>,
        db: Arc<Mutex<Database>>,
        provider: Arc<AppProvider>,
    ) -> Self {
        Self {
            icons_dir,
            extractor,
            db,
            provider,
            icon_size: DEFAULT_ICON_SIZE,
            sync_in_progress: AtomicBool::new(false),
        }
    }

    /// キャッシュディレクトリのパスを返す。
    pub fn icons_dir(&self) -> &Path {
        &self.icons_dir
    }

    /// バックグラウンドのブロッキングスレッドでアイコン抽出・キャッシュ同期を実行する。
    ///
    /// Windows の COM / GDI 呼び出しやディスク I/O で Tokio ランタイムをブロックしないよう
    /// `spawn_blocking` で実行する。
    pub fn spawn_sync(self: &Arc<Self>, entries: Vec<AppEntry>) -> tokio::task::JoinHandle<()> {
        let manager = Arc::clone(self);
        tokio::task::spawn_blocking(move || {
            manager.sync_icons(&entries);
        })
    }

    /// 渡された `entries` に対してアイコン抽出・PNG 保存・DB / メモリ更新を同期実行する。
    pub fn sync_icons(&self, entries: &[AppEntry]) {
        if entries.is_empty() {
            return;
        }

        if self
            .sync_in_progress
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            tracing::debug!("icon cache sync already in progress; skipping duplicate run");
            return;
        }
        let _guard = SyncGuard(&self.sync_in_progress);

        // キャッシュディレクトリを 1 回だけ走査して既存 PNG のハッシュ集合を構築
        let mut cached_hashes = match load_existing_icon_hashes(&self.icons_dir) {
            Ok(hashes) => hashes,
            Err(_) => {
                if let Err(err) = fs::create_dir_all(&self.icons_dir) {
                    tracing::warn!(
                        dir = %self.icons_dir.display(),
                        error = %err,
                        "failed to create icon cache directory"
                    );
                    return;
                }
                HashSet::new()
            }
        };

        // 既にハッシュが設定され、対応 PNG もキャッシュ済みのエントリを高速に除外
        let mut active_hashes: HashSet<String> = entries
            .iter()
            .filter_map(|e| e.icon_hash.as_ref().filter(|h| !h.is_empty()).cloned())
            .collect();
        let mut pending = Vec::new();
        let mut skipped_count = 0usize;
        for entry in entries {
            let is_cached = entry
                .icon_hash
                .as_deref()
                .filter(|h| !h.is_empty())
                .is_some_and(|h| cached_hashes.contains(h));
            if is_cached {
                skipped_count += 1;
            } else {
                pending.push(entry);
            }
        }

        if pending.is_empty() {
            sweep_orphan_icon_files(&self.icons_dir, &active_hashes);
            tracing::debug!(
                total = entries.len(),
                skipped = skipped_count,
                "all application icons are already cached; skipping extraction"
            );
            return;
        }

        let mut extracted_count = 0usize;
        let mut db_updates: Vec<(String, String)> = Vec::new();

        for entry in pending {
            let png_bytes = match self.extractor.extract_png(entry, self.icon_size) {
                Ok(Some(bytes)) if !bytes.is_empty() => bytes,
                Ok(_) => continue,
                Err(err) => {
                    tracing::debug!(
                        app_id = %entry.id,
                        app_name = %entry.name,
                        error = %err,
                        "icon extraction failed"
                    );
                    continue;
                }
            };

            let hash = sha256_hex(&png_bytes);
            if !cached_hashes.contains(&hash) {
                let target_path = self.icon_path(&hash);
                if let Err(err) = write_atomic(&target_path, &png_bytes) {
                    tracing::warn!(
                        app_id = %entry.id,
                        path = %target_path.display(),
                        error = %err,
                        "failed to write icon cache file"
                    );
                    continue;
                }
                cached_hashes.insert(hash.clone());
            }
            active_hashes.insert(hash.clone());

            // ハッシュ値に変化がある場合のみ SQLite バッチ更新キューとインメモリキャッシュを更新
            if entry.icon_hash.as_deref() != Some(hash.as_str()) {
                db_updates.push((entry.id.clone(), hash.clone()));
                self.provider.update_icon_hash(&entry.id, hash);
            }

            extracted_count += 1;
        }

        let db_updated_count = if db_updates.is_empty() {
            0
        } else {
            let mut db_guard = self.db.lock().unwrap_or_else(|e| e.into_inner());
            match db_guard.batch_update_icon_hashes(&db_updates) {
                Ok(n) => n,
                Err(err) => {
                    tracing::warn!(error = %err, "failed to batch update icon_hash in SQLite");
                    0
                }
            }
        };
        sweep_orphan_icon_files(&self.icons_dir, &active_hashes);

        tracing::info!(
            total = entries.len(),
            extracted = extracted_count,
            db_updated = db_updated_count,
            skipped = skipped_count,
            "icon cache synchronization finished"
        );
    }

    fn icon_path(&self, hash: &str) -> PathBuf {
        self.icons_dir.join(format!("{hash}.png"))
    }
}

fn load_existing_icon_hashes(dir: &Path) -> std::io::Result<HashSet<String>> {
    let mut hashes = HashSet::new();
    for entry in fs::read_dir(dir)? {
        let Ok(entry) = entry else {
            continue;
        };
        let file_name = entry.file_name();
        if let Some(stem) = file_name.to_str().and_then(|s| s.strip_suffix(".png")) {
            if !stem.is_empty() {
                hashes.insert(stem.to_string());
            }
        }
    }
    Ok(hashes)
}

/// バイト列の SHA-256 ハッシュを小文字 16 進文字列として返す。
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02x}");
    }
    hex
}

fn write_atomic(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp_name = format!(
        ".{}.tmp",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("icon")
    );
    let tmp_path = target.with_file_name(tmp_name);
    fs::write(&tmp_path, bytes)?;
    match fs::rename(&tmp_path, target) {
        Ok(()) => Ok(()),
        Err(err) => {
            // Windows で既存ファイルへの上書き rename が失敗した場合のフォールバック
            if target.exists() {
                let _ = fs::remove_file(&tmp_path);
                Ok(())
            } else {
                let _ = fs::remove_file(&tmp_path);
                Err(err)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use kasumi_core::model::AppSource;
    use kasumi_platform::{AppLauncher, PlatformError};

    struct DummyLauncher;
    impl AppLauncher for DummyLauncher {
        fn launch(&self, _entry: &AppEntry, _elevated: bool) -> Result<(), PlatformError> {
            Ok(())
        }
        fn open_install_dir(&self, _entry: &AppEntry) -> Result<(), PlatformError> {
            Ok(())
        }
    }

    struct CountingIconExtractor {
        calls: AtomicUsize,
        payload: Vec<u8>,
    }

    impl IconExtractor for CountingIconExtractor {
        fn extract_png(
            &self,
            _entry: &AppEntry,
            _size: u32,
        ) -> Result<Option<Vec<u8>>, PlatformError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(Some(self.payload.clone()))
        }
    }

    #[test]
    fn extracts_caches_and_skips_existing_icons() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "kasumi-icon-cache-test-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&tmp_dir);

        let entry = AppEntry {
            id: "demo".to_string(),
            name: "Demo".to_string(),
            alt_names: vec![],
            exec_path: Some(PathBuf::from("/apps/demo.exe")),
            launch_args: None,
            working_dir: None,
            aumid: None,
            icon_hash: None,
            source: AppSource::StartMenu,
            updated_at: 1_700_000_000,
            shortcut_path: None,
        };

        let db = Arc::new(Mutex::new(Database::open_in_memory().unwrap()));
        db.lock().unwrap().upsert_apps(&[entry.clone()]).unwrap();

        let provider = Arc::new(AppProvider::new(
            vec![entry.clone()],
            HashMap::new(),
            Arc::clone(&db),
            Arc::new(DummyLauncher),
            tmp_dir.clone(),
        ));

        let extractor = Arc::new(CountingIconExtractor {
            calls: AtomicUsize::new(0),
            payload: b"\x89PNG\r\n\x1a\nfake-png-bytes".to_vec(),
        });

        let manager = IconCacheManager::new(
            tmp_dir.clone(),
            extractor.clone(),
            Arc::clone(&db),
            Arc::clone(&provider),
        );

        manager.sync_icons(&[entry]);
        assert_eq!(extractor.calls.load(Ordering::SeqCst), 1);

        let expected_hash = sha256_hex(b"\x89PNG\r\n\x1a\nfake-png-bytes");
        assert!(tmp_dir.join(format!("{expected_hash}.png")).exists());

        let snapshot = provider.apps_snapshot();
        assert_eq!(snapshot[0].icon_hash.as_deref(), Some(expected_hash.as_str()));

        let db_apps = db.lock().unwrap().list_apps().unwrap();
        assert_eq!(db_apps[0].icon_hash.as_deref(), Some(expected_hash.as_str()));

        // 2 回目は既にファイルが存在するため抽出をスキップする
        manager.sync_icons(&snapshot);
        assert_eq!(extractor.calls.load(Ordering::SeqCst), 1);

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}

fn sweep_orphan_icon_files(
    icons_dir: &std::path::Path,
    active_hashes: &std::collections::HashSet<String>,
) {
    use std::time::{Duration, SystemTime};

    const ORPHAN_PNG_MAX_AGE: Duration = Duration::from_secs(7 * 86_400);
    const TEMP_FILE_MAX_AGE: Duration = Duration::from_secs(3_600);

    let Ok(read_dir) = std::fs::read_dir(icons_dir) else {
        return;
    };
    let now = SystemTime::now();

    for entry in read_dir.flatten() {
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };

        let age = entry
            .metadata()
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|mtime| now.duration_since(mtime).ok())
            .unwrap_or(Duration::ZERO);

        if name_str.starts_with('.') && name_str.ends_with(".tmp") {
            if age >= TEMP_FILE_MAX_AGE {
                let _ = std::fs::remove_file(entry.path());
            }
            continue;
        }

        if let Some(stem) = name_str.strip_suffix(".png") {
            if stem.len() == 64
                && stem.bytes().all(|b| b.is_ascii_hexdigit())
                && !active_hashes.contains(stem)
                && age >= ORPHAN_PNG_MAX_AGE
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}
