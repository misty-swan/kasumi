//! SQLite 永続化レイヤー（アプリ一覧および Frecency 利用履歴）。

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection};

use crate::error::CoreError;
use crate::model::{AppEntry, AppSource, QueryAffinityRecord, UsageRecord};
use crate::search::normalize_query_key;

const MAX_QUERY_AFFINITY_LEN: usize = 32;
const MAX_QUERY_AFFINITY_ROWS: i64 = 1024;

/// Kasumi のローカル状態（`apps` / `usage` テーブル）を管理する SQLite ラッパー。
pub struct Database {
    conn: Connection,
}

impl Database {
    /// 指定パスの SQLite データベースを開く。
    ///
    /// 親ディレクトリが存在しない場合は自動で作成し、WAL モード設定とテーブル初期化を行う。
    pub fn open(path: &Path) -> Result<Self, CoreError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let conn = Connection::open(path)?;
        Self::init(conn)
    }

    /// テストや一時利用向けのインメモリ SQLite データベースを開く。
    pub fn open_in_memory() -> Result<Self, CoreError> {
        let conn = Connection::open_in_memory()?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, CoreError> {
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;

            CREATE TABLE IF NOT EXISTS apps (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                alt_names TEXT NOT NULL,
                exec_path TEXT,
                launch_args TEXT,
                working_dir TEXT,
                aumid TEXT,
                icon_hash TEXT,
                source TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS usage (
                item_id TEXT PRIMARY KEY,
                launch_count INTEGER NOT NULL,
                last_used_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS query_affinity (
                norm_query TEXT NOT NULL,
                item_id TEXT NOT NULL,
                select_count INTEGER NOT NULL,
                last_used_at INTEGER NOT NULL,
                PRIMARY KEY (norm_query, item_id)
            );
            ",
        )?;

        let has_shortcut_path = {
            let mut stmt = conn.prepare("PRAGMA table_info(apps)")?;
            let cols = stmt.query_map([], |row| row.get::<_, String>(1))?;
            let mut found = false;
            for col in cols {
                if col?.eq_ignore_ascii_case("shortcut_path") {
                    found = true;
                    break;
                }
            }
            found
        };
        if !has_shortcut_path {
            conn.execute("ALTER TABLE apps ADD COLUMN shortcut_path TEXT", [])?;
        }

        Ok(Self { conn })
    }

    /// アプリ一覧をトランザクション内で UPSERT する。
    ///
    /// 新しい `AppEntry` の `icon_hash` が `None` の場合は、既存の `icon_hash` を保持する。
    pub fn upsert_apps(&mut self, apps: &[AppEntry]) -> Result<(), CoreError> {
        if apps.is_empty() {
            return Ok(());
        }

        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "
                INSERT INTO apps (
                    id, name, alt_names, exec_path, launch_args,
                    working_dir, aumid, icon_hash, source, updated_at, shortcut_path
                )
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                ON CONFLICT(id) DO UPDATE SET
                    name = excluded.name,
                    alt_names = excluded.alt_names,
                    exec_path = excluded.exec_path,
                    launch_args = excluded.launch_args,
                    working_dir = excluded.working_dir,
                    aumid = excluded.aumid,
                    icon_hash = COALESCE(excluded.icon_hash, apps.icon_hash),
                    source = excluded.source,
                    updated_at = excluded.updated_at,
                    shortcut_path = excluded.shortcut_path
                ",
            )?;

            for app in apps {
                let alt_names = encode_alt_names(&app.alt_names);
                let exec_path = path_to_string(app.exec_path.as_ref());
                let working_dir = path_to_string(app.working_dir.as_ref());
                let shortcut_path = path_to_string(app.shortcut_path.as_ref());
                stmt.execute(params![
                    app.id,
                    app.name,
                    alt_names,
                    exec_path,
                    app.launch_args,
                    working_dir,
                    app.aumid,
                    app.icon_hash,
                    app.source.as_str(),
                    app.updated_at,
                    shortcut_path,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// `apps` テーブルの内容をトランザクション内で全置換する。
    ///
    /// 同一 `id` の既存レコードに `icon_hash` が存在し、新しい `AppEntry.icon_hash` が `None` の場合は
    /// 既存の `icon_hash` を引き継ぐ。入力スライス内に重複 `id` が含まれる場合は後続のエントリで上書きし、
    /// `icon_hash` は非 `None` 値を保持する。
    pub fn replace_apps(&mut self, apps: &[AppEntry]) -> Result<(), CoreError> {
        let tx = self.conn.transaction()?;
        if apps.is_empty() {
            tx.execute("DELETE FROM apps", [])?;
            tx.commit()?;
            return Ok(());
        }

        {
            let mut existing_icons: HashMap<String, String> = HashMap::new();
            {
                let mut select_stmt = tx
                    .prepare_cached("SELECT id, icon_hash FROM apps WHERE icon_hash IS NOT NULL")?;
                let rows = select_stmt.query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?;
                for row in rows {
                    let (id, hash) = row?;
                    existing_icons.insert(id, hash);
                }
            }

            tx.execute("DELETE FROM apps", [])?;

            let mut insert_stmt = tx.prepare_cached(
                "
                INSERT INTO apps (
                    id, name, alt_names, exec_path, launch_args,
                    working_dir, aumid, icon_hash, source, updated_at, shortcut_path
                )
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                ON CONFLICT(id) DO UPDATE SET
                    name = excluded.name,
                    alt_names = excluded.alt_names,
                    exec_path = excluded.exec_path,
                    launch_args = excluded.launch_args,
                    working_dir = excluded.working_dir,
                    aumid = excluded.aumid,
                    icon_hash = COALESCE(excluded.icon_hash, apps.icon_hash),
                    source = excluded.source,
                    updated_at = excluded.updated_at,
                    shortcut_path = excluded.shortcut_path
                ",
            )?;

            for app in apps {
                let alt_names = encode_alt_names(&app.alt_names);
                let exec_path = path_to_string(app.exec_path.as_ref());
                let working_dir = path_to_string(app.working_dir.as_ref());
                let shortcut_path = path_to_string(app.shortcut_path.as_ref());
                let icon_hash = app
                    .icon_hash
                    .as_deref()
                    .or_else(|| existing_icons.get(&app.id).map(String::as_str));

                insert_stmt.execute(params![
                    app.id,
                    app.name,
                    alt_names,
                    exec_path,
                    app.launch_args,
                    working_dir,
                    app.aumid,
                    icon_hash,
                    app.source.as_str(),
                    app.updated_at,
                    shortcut_path,
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// 保存されているすべての `AppEntry` を取得する。
    pub fn list_apps(&self) -> Result<Vec<AppEntry>, CoreError> {
        let mut stmt = self.conn.prepare_cached(
            "
            SELECT
                id, name, alt_names, exec_path, launch_args,
                working_dir, aumid, icon_hash, source, updated_at, shortcut_path
            FROM apps
            ORDER BY name ASC, id ASC
            ",
        )?;

        let rows = stmt.query_map([], |row| {
            let alt_names_raw: String = row.get(2)?;
            let exec_path_raw: Option<String> = row.get(3)?;
            let working_dir_raw: Option<String> = row.get(5)?;
            let source_raw: String = row.get(8)?;
            let shortcut_path_raw: Option<String> = row.get(10)?;

            Ok(AppEntry {
                id: row.get(0)?,
                name: row.get(1)?,
                alt_names: decode_alt_names(&alt_names_raw),
                exec_path: exec_path_raw.map(PathBuf::from),
                launch_args: row.get(4)?,
                working_dir: working_dir_raw.map(PathBuf::from),
                aumid: row.get(6)?,
                icon_hash: row.get(7)?,
                source: AppSource::from_str_lossy(&source_raw),
                updated_at: row.get(9)?,
                shortcut_path: shortcut_path_raw.map(PathBuf::from),
            })
        })?;

        let mut result = Vec::new();
        for row in rows {
            result.push(row?);
        }
        Ok(result)
    }

    /// 指定したアプリの `icon_hash` を更新する。
    pub fn update_icon_hash(&self, app_id: &str, icon_hash: &str) -> Result<(), CoreError> {
        let mut stmt = self
            .conn
            .prepare_cached("UPDATE apps SET icon_hash = ?1 WHERE id = ?2")?;
        stmt.execute(params![icon_hash, app_id])?;
        Ok(())
    }

    /// アイテムの起動を記録し、`launch_count` を +1 した最新の `UsageRecord` を返す。
    pub fn record_launch(&self, item_id: &str, now_unix: i64) -> Result<UsageRecord, CoreError> {
        let mut stmt = self.conn.prepare_cached(
            "
            INSERT INTO usage (item_id, launch_count, last_used_at)
            VALUES (?1, 1, ?2)
            ON CONFLICT(item_id) DO UPDATE SET
                launch_count = launch_count + 1,
                last_used_at = excluded.last_used_at
            RETURNING item_id, launch_count, last_used_at
            ",
        )?;
        let record = stmt.query_row(params![item_id, now_unix], |row| {
            let count: i64 = row.get(1)?;
            Ok(UsageRecord {
                item_id: row.get(0)?,
                launch_count: count.max(0) as u64,
                last_used_at: row.get(2)?,
            })
        })?;
        Ok(record)
    }

    /// すべての利用履歴を `item_id -> UsageRecord` のマップとして読み込む。
    pub fn load_all_usage(&self) -> Result<HashMap<String, UsageRecord>, CoreError> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT item_id, launch_count, last_used_at FROM usage")?;

        let rows = stmt.query_map([], |row| {
            let count: i64 = row.get(1)?;
            Ok(UsageRecord {
                item_id: row.get(0)?,
                launch_count: count.max(0) as u64,
                last_used_at: row.get(2)?,
            })
        })?;

        let mut map = HashMap::new();
        for row in rows {
            let record = row?;
            map.insert(record.item_id.clone(), record);
        }
        Ok(map)
    }

    /// クエリに対するアイテム選択を記録し、1024 件を超えた古いレコードを削除する。
    pub fn record_query_affinity(
        &self,
        norm_query: &str,
        item_id: &str,
        now_unix: i64,
    ) -> Result<Option<QueryAffinityRecord>, CoreError> {
        let normalized = normalize_query_key(norm_query);
        let key: String = normalized.chars().take(MAX_QUERY_AFFINITY_LEN).collect();
        if key.is_empty() || item_id.trim().is_empty() {
            return Ok(None);
        }

        let record = {
            let mut stmt = self.conn.prepare_cached(
                "
                INSERT INTO query_affinity (norm_query, item_id, select_count, last_used_at)
                VALUES (?1, ?2, 1, ?3)
                ON CONFLICT(norm_query, item_id) DO UPDATE SET
                    select_count = select_count + 1,
                    last_used_at = excluded.last_used_at
                RETURNING norm_query, item_id, select_count, last_used_at
                ",
            )?;
            stmt.query_row(params![key, item_id, now_unix], |row| {
                let count: i64 = row.get(2)?;
                Ok(QueryAffinityRecord {
                    norm_query: row.get(0)?,
                    item_id: row.get(1)?,
                    select_count: count.max(0) as u64,
                    last_used_at: row.get(3)?,
                })
            })?
        };

        let total: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM query_affinity", [], |r| r.get(0))?;
        if total > MAX_QUERY_AFFINITY_ROWS {
            let excess = total - MAX_QUERY_AFFINITY_ROWS;
            self.conn.execute(
                "
                DELETE FROM query_affinity
                WHERE rowid IN (
                    SELECT rowid FROM query_affinity
                    ORDER BY last_used_at ASC, select_count ASC, rowid ASC
                    LIMIT ?1
                )
                ",
                params![excess],
            )?;
        }

        Ok(Some(record))
    }

    /// すべてのクエリ親和性履歴を `norm_query -> Vec<QueryAffinityRecord>` として読み込む。
    pub fn load_all_query_affinity(
        &self,
    ) -> Result<HashMap<String, Vec<QueryAffinityRecord>>, CoreError> {
        let mut stmt = self.conn.prepare_cached(
            "
            SELECT norm_query, item_id, select_count, last_used_at
            FROM query_affinity
            ORDER BY select_count DESC, last_used_at DESC
            ",
        )?;
        let rows = stmt.query_map([], |row| {
            let count: i64 = row.get(2)?;
            Ok(QueryAffinityRecord {
                norm_query: row.get(0)?,
                item_id: row.get(1)?,
                select_count: count.max(0) as u64,
                last_used_at: row.get(3)?,
            })
        })?;

        let mut map: HashMap<String, Vec<QueryAffinityRecord>> = HashMap::new();
        for row in rows {
            let rec = row?;
            map.entry(rec.norm_query.clone()).or_default().push(rec);
        }
        Ok(map)
    }
}

fn encode_alt_names(alt_names: &[String]) -> String {
    alt_names
        .iter()
        .map(|s| s.replace("\r\n", " ").replace(['\n', '\r'], " "))
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn decode_alt_names(raw: &str) -> Vec<String> {
    if raw.is_empty() {
        Vec::new()
    } else {
        raw.split('\n')
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .collect()
    }
}

fn path_to_string(path: Option<&PathBuf>) -> Option<String> {
    path.map(|p| p.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_app(id: &str, name: &str, source: AppSource, icon_hash: Option<&str>) -> AppEntry {
        AppEntry {
            id: id.to_string(),
            name: name.to_string(),
            alt_names: vec!["Alias One".to_string(), "別名2".to_string()],
            exec_path: Some(PathBuf::from(format!("/apps/{id}.exe"))),
            launch_args: Some("--silent".to_string()),
            working_dir: Some(PathBuf::from("/apps")),
            aumid: if matches!(source, AppSource::StoreApp) {
                Some(format!("Vendor.{id}!App"))
            } else {
                None
            },
            icon_hash: icon_hash.map(ToString::to_string),
            source,
            updated_at: 1_700_000_000,
            shortcut_path: Some(PathBuf::from(format!("/shortcuts/{id}.lnk"))),
        }
    }

    #[test]
    fn upsert_and_list_apps_roundtrip() {
        let mut db = Database::open_in_memory().unwrap();
        let app1 = sample_app("vscode", "Visual Studio Code", AppSource::StartMenu, Some("hash1"));
        let app2 = sample_app("calc", "電卓", AppSource::StoreApp, None);

        db.upsert_apps(&[app1.clone(), app2.clone()]).unwrap();
        let loaded = db.list_apps().unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0], app1);
        assert_eq!(loaded[1], app2);

        // icon_hash が None の再 UPSERT でも既存の icon_hash が保持される
        let mut updated_app1 = app1.clone();
        updated_app1.name = "VS Code".to_string();
        updated_app1.icon_hash = None;
        db.upsert_apps(&[updated_app1]).unwrap();

        let reloaded = db.list_apps().unwrap();
        let vscode = reloaded.iter().find(|a| a.id == "vscode").unwrap();
        assert_eq!(vscode.name, "VS Code");
        assert_eq!(vscode.icon_hash.as_deref(), Some("hash1"));
    }

    #[test]
    fn replace_apps_removes_stale_and_preserves_icon_hash() {
        let mut db = Database::open_in_memory().unwrap();
        let old_app = sample_app("old", "Old App", AppSource::StartMenu, Some("old_hash"));
        let keep_app = sample_app("keep", "Keep App", AppSource::CustomDir, Some("keep_hash"));

        db.upsert_apps(&[old_app, keep_app]).unwrap();

        let keep_updated = sample_app("keep", "Keep App v2", AppSource::CustomDir, None);
        let new_app = sample_app("new", "New App", AppSource::StoreApp, Some("new_hash"));
        db.replace_apps(&[keep_updated, new_app]).unwrap();

        let loaded = db.list_apps().unwrap();
        assert_eq!(loaded.len(), 2);
        assert!(loaded.iter().all(|a| a.id != "old"));

        let keep = loaded.iter().find(|a| a.id == "keep").unwrap();
        assert_eq!(keep.name, "Keep App v2");
        assert_eq!(keep.icon_hash.as_deref(), Some("keep_hash"));

        let added = loaded.iter().find(|a| a.id == "new").unwrap();
        assert_eq!(added.icon_hash.as_deref(), Some("new_hash"));
    }

    #[test]
    fn update_icon_hash_updates_target_row() {
        let mut db = Database::open_in_memory().unwrap();
        let app = sample_app("notepad", "Notepad", AppSource::StartMenu, None);
        db.upsert_apps(&[app]).unwrap();

        db.update_icon_hash("notepad", "sha256_deadbeef").unwrap();
        let loaded = db.list_apps().unwrap();
        assert_eq!(loaded[0].icon_hash.as_deref(), Some("sha256_deadbeef"));
    }

    #[test]
    fn record_launch_and_load_all_usage() {
        let db = Database::open_in_memory().unwrap();

        let first = db.record_launch("vscode", 1_700_000_100).unwrap();
        assert_eq!(first.item_id, "vscode");
        assert_eq!(first.launch_count, 1);
        assert_eq!(first.last_used_at, 1_700_000_100);

        let second = db.record_launch("vscode", 1_700_000_500).unwrap();
        assert_eq!(second.launch_count, 2);
        assert_eq!(second.last_used_at, 1_700_000_500);

        let other = db.record_launch("calc", 1_700_000_200).unwrap();
        assert_eq!(other.launch_count, 1);

        let all = db.load_all_usage().unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all["vscode"], second);
        assert_eq!(all["calc"], other);
    }

    #[test]
    fn legacy_migration_and_query_affinity_pruning() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE apps (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, alt_names TEXT NOT NULL,
                exec_path TEXT, launch_args TEXT, working_dir TEXT,
                aumid TEXT, icon_hash TEXT, source TEXT NOT NULL, updated_at INTEGER NOT NULL
            );
            INSERT INTO apps VALUES ('legacy', 'Legacy', '', NULL, NULL, NULL, NULL, NULL, 'start_menu', 1);",
        )
        .unwrap();
        let db = Database::init(conn).unwrap();
        let apps = db.list_apps().unwrap();
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].shortcut_path, None);

        assert_eq!(db.record_query_affinity("   ", "vscode", 100).unwrap(), None);
        let long_q = "あ".repeat(40);
        let rec = db.record_query_affinity(&long_q, "vscode", 100).unwrap().unwrap();
        assert_eq!(rec.norm_query.chars().count(), 32);

        for i in 0..1030 {
            db.record_query_affinity(&format!("q_{i}"), "app", 1_000 + i).unwrap();
        }
        let all = db.load_all_query_affinity().unwrap();
        let total_rows: usize = all.values().map(Vec::len).sum();
        assert_eq!(total_rows, 1024);
        assert!(!all.contains_key(&rec.norm_query));
        assert!(all.contains_key("q_1029"));
    }
}
