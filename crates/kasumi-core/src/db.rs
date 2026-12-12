//! SQLite 永続化レイヤー（アプリ一覧・EWMA Frecency・Query Affinity）。

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};

use crate::error::CoreError;
use crate::frecency::next_ewma_milli;
use crate::model::{AppEntry, AppSource, QueryAffinityRecord, UsageRecord};
use crate::search::normalize_query_key;

const MAX_QUERY_AFFINITY_LEN: usize = 32;
const MAX_QUERY_AFFINITY_ROWS: i64 = 1024;
const TARGET_USER_VERSION: i32 = 2;

/// Kasumi のローカル状態（`apps` / `usage` / `query_affinity` テーブル）を管理する SQLite ラッパー。
pub struct Database {
    conn: Connection,
}

impl Database {
    /// 指定パスの SQLite データベースを開く。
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
            PRAGMA cache_size = -256;
            PRAGMA journal_size_limit = 524288;
            PRAGMA temp_store = MEMORY;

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
                updated_at INTEGER NOT NULL,
                shortcut_path TEXT
            );

            CREATE TABLE IF NOT EXISTS usage (
                item_id TEXT PRIMARY KEY,
                launch_count INTEGER NOT NULL,
                last_used_at INTEGER NOT NULL,
                ewma_milli INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS query_affinity (
                norm_query TEXT NOT NULL,
                item_id TEXT NOT NULL,
                select_count INTEGER NOT NULL,
                last_used_at INTEGER NOT NULL,
                ewma_milli INTEGER NOT NULL DEFAULT 0,
                PRIMARY KEY (norm_query, item_id)
            );
            ",
        )?;

        let user_ver: i32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if user_ver < TARGET_USER_VERSION {
            ensure_column_exists(&conn, "apps", "shortcut_path", "TEXT")?;
            ensure_column_exists(&conn, "usage", "ewma_milli", "INTEGER NOT NULL DEFAULT 0")?;
            ensure_column_exists(
                &conn,
                "query_affinity",
                "ewma_milli",
                "INTEGER NOT NULL DEFAULT 0",
            )?;
            conn.execute_batch(&format!("PRAGMA user_version = {TARGET_USER_VERSION};"))?;
        }

        Ok(Self { conn })
    }

    /// アプリ一覧をトランザクション内で UPSERT する。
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

    /// 複数アプリの `icon_hash` を単一トランザクションで一括更新する。
    pub fn batch_update_icon_hashes(
        &mut self,
        updates: &[(String, String)],
    ) -> Result<usize, CoreError> {
        if updates.is_empty() {
            return Ok(0);
        }
        let tx = self.conn.transaction()?;
        let mut updated = 0usize;
        {
            let mut stmt = tx.prepare_cached("UPDATE apps SET icon_hash = ?1 WHERE id = ?2")?;
            for (app_id, hash) in updates {
                updated += stmt.execute(params![hash, app_id])?;
            }
        }
        tx.commit()?;
        Ok(updated)
    }

    /// アイテムの起動を記録し、EWMA 減衰を更新した最新の `UsageRecord` を返す。
    pub fn record_launch(&self, item_id: &str, now_unix: i64) -> Result<UsageRecord, CoreError> {
        record_launch_on_conn(&self.conn, item_id, now_unix)
    }

    /// 起動履歴と（クエリ非空時の）クエリ親和性を **単一トランザクション** で記録する。
    pub fn record_execution(
        &mut self,
        item_id: &str,
        raw_query: Option<&str>,
        now_unix: i64,
    ) -> Result<(UsageRecord, Option<QueryAffinityRecord>), CoreError> {
        let tx = self.conn.transaction()?;
        let usage = record_launch_on_conn(&tx, item_id, now_unix)?;
        let affinity = match raw_query {
            Some(q) if !q.trim().is_empty() => {
                record_query_affinity_on_conn(&tx, q, item_id, now_unix)?
            }
            _ => None,
        };
        tx.commit()?;
        Ok((usage, affinity))
    }

    /// すべての利用履歴を `item_id -> UsageRecord` のマップとして読み込む。
    pub fn load_all_usage(&self) -> Result<HashMap<String, UsageRecord>, CoreError> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT item_id, launch_count, last_used_at, ewma_milli FROM usage")?;

        let rows = stmt.query_map([], |row| {
            let count: i64 = row.get(1)?;
            let ewma: i64 = row.get(3)?;
            Ok(UsageRecord {
                item_id: row.get(0)?,
                launch_count: count.max(0) as u64,
                last_used_at: row.get(2)?,
                ewma_milli: ewma.max(0) as u64,
            })
        })?;

        let mut map = HashMap::new();
        for row in rows {
            let record = row?;
            map.insert(record.item_id.clone(), record);
        }
        Ok(map)
    }

    /// クエリに対するアイテム選択を記録し、新規挿入時に 1024 件を超えた古いレコードを削除する。
    pub fn record_query_affinity(
        &self,
        norm_query: &str,
        item_id: &str,
        now_unix: i64,
    ) -> Result<Option<QueryAffinityRecord>, CoreError> {
        record_query_affinity_on_conn(&self.conn, norm_query, item_id, now_unix)
    }

    /// すべてのクエリ親和性履歴を `BTreeMap<norm_query, Vec<QueryAffinityRecord>>` として読み込む。
    pub fn load_all_query_affinity(
        &self,
    ) -> Result<BTreeMap<String, Vec<QueryAffinityRecord>>, CoreError> {
        let mut stmt = self.conn.prepare_cached(
            "
            SELECT norm_query, item_id, select_count, last_used_at, ewma_milli
            FROM query_affinity
            ORDER BY ewma_milli DESC, select_count DESC, last_used_at DESC
            ",
        )?;
        let rows = stmt.query_map([], |row| {
            let count: i64 = row.get(2)?;
            let ewma: i64 = row.get(4)?;
            Ok(QueryAffinityRecord {
                norm_query: row.get(0)?,
                item_id: row.get(1)?,
                select_count: count.max(0) as u64,
                last_used_at: row.get(3)?,
                ewma_milli: ewma.max(0) as u64,
            })
        })?;

        let mut map: BTreeMap<String, Vec<QueryAffinityRecord>> = BTreeMap::new();
        for row in rows {
            let rec = row?;
            map.entry(rec.norm_query.clone()).or_default().push(rec);
        }
        Ok(map)
    }

    /// `apps` テーブルに存在せず、`now_unix - max_age_secs` より古い孤立した履歴レコードを掃除する。
    pub fn prune_stale_records(
        &mut self,
        now_unix: i64,
        max_age_secs: i64,
    ) -> Result<usize, CoreError> {
        let cutoff = now_unix.saturating_sub(max_age_secs.max(0));
        let tx = self.conn.transaction()?;
        let mut deleted = 0usize;
        deleted += tx.execute(
            "DELETE FROM usage WHERE last_used_at < ?1 AND item_id NOT IN (SELECT id FROM apps)",
            params![cutoff],
        )?;
        deleted += tx.execute(
            "DELETE FROM query_affinity WHERE last_used_at < ?1 AND item_id NOT IN (SELECT id FROM apps)",
            params![cutoff],
        )?;
        tx.commit()?;
        Ok(deleted)
    }
}

fn ensure_column_exists(
    conn: &Connection,
    table: &str,
    col_name: &str,
    col_def: &str,
) -> Result<(), CoreError> {
    let has_col = {
        let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let cols = stmt.query_map([], |row| row.get::<_, String>(1))?;
        let mut found = false;
        for col in cols {
            if col?.eq_ignore_ascii_case(col_name) {
                found = true;
                break;
            }
        }
        found
    };
    if !has_col {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {col_name} {col_def}"),
            [],
        )?;
    }
    Ok(())
}

fn record_launch_on_conn(
    conn: &Connection,
    item_id: &str,
    now_unix: i64,
) -> Result<UsageRecord, CoreError> {
    let prev: Option<(i64, i64, i64)> = conn
        .prepare_cached(
            "SELECT launch_count, last_used_at, ewma_milli FROM usage WHERE item_id = ?1",
        )?
        .query_row(params![item_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;

    let (next_count, ewma_milli) = match prev {
        Some((cnt, last_ts, prev_ewma)) => {
            let c = cnt.max(0) as u64;
            let e = next_ewma_milli(prev_ewma.max(0) as u64, c, last_ts, now_unix);
            (c.saturating_add(1), e)
        }
        None => (1, next_ewma_milli(0, 0, now_unix, now_unix)),
    };

    conn.prepare_cached(
        "
        INSERT INTO usage (item_id, launch_count, last_used_at, ewma_milli)
        VALUES (?1, ?2, ?3, ?4)
        ON CONFLICT(item_id) DO UPDATE SET
            launch_count = excluded.launch_count,
            last_used_at = excluded.last_used_at,
            ewma_milli = excluded.ewma_milli
        ",
    )?
    .execute(params![item_id, next_count as i64, now_unix, ewma_milli as i64])?;

    Ok(UsageRecord {
        item_id: item_id.to_string(),
        launch_count: next_count,
        last_used_at: now_unix,
        ewma_milli,
    })
}

fn record_query_affinity_on_conn(
    conn: &Connection,
    norm_query: &str,
    item_id: &str,
    now_unix: i64,
) -> Result<Option<QueryAffinityRecord>, CoreError> {
    let normalized = normalize_query_key(norm_query);
    let key: String = normalized.chars().take(MAX_QUERY_AFFINITY_LEN).collect();
    if key.is_empty() || item_id.trim().is_empty() {
        return Ok(None);
    }

    let prev: Option<(i64, i64, i64)> = conn
        .prepare_cached(
            "SELECT select_count, last_used_at, ewma_milli FROM query_affinity WHERE norm_query = ?1 AND item_id = ?2",
        )?
        .query_row(params![&key, item_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;

    let is_new_row = prev.is_none();
    let (next_count, ewma_milli) = match prev {
        Some((cnt, last_ts, prev_ewma)) => {
            let c = cnt.max(0) as u64;
            let e = next_ewma_milli(prev_ewma.max(0) as u64, c, last_ts, now_unix);
            (c.saturating_add(1), e)
        }
        None => (1, next_ewma_milli(0, 0, now_unix, now_unix)),
    };

    conn.prepare_cached(
        "
        INSERT INTO query_affinity (norm_query, item_id, select_count, last_used_at, ewma_milli)
        VALUES (?1, ?2, ?3, ?4, ?5)
        ON CONFLICT(norm_query, item_id) DO UPDATE SET
            select_count = excluded.select_count,
            last_used_at = excluded.last_used_at,
            ewma_milli = excluded.ewma_milli
        ",
    )?
    .execute(params![
        &key,
        item_id,
        next_count as i64,
        now_unix,
        ewma_milli as i64
    ])?;

    if is_new_row {
        let total: i64 = conn.query_row("SELECT COUNT(*) FROM query_affinity", [], |r| r.get(0))?;
        if total > MAX_QUERY_AFFINITY_ROWS {
            let excess = total - MAX_QUERY_AFFINITY_ROWS;
            conn.execute(
                "
                DELETE FROM query_affinity
                WHERE rowid IN (
                    SELECT rowid FROM query_affinity
                    ORDER BY last_used_at ASC, ewma_milli ASC, select_count ASC, rowid ASC
                    LIMIT ?1
                )
                ",
                params![excess],
            )?;
        }
    }

    Ok(Some(QueryAffinityRecord {
        norm_query: key,
        item_id: item_id.to_string(),
        select_count: next_count,
        last_used_at: now_unix,
        ewma_milli,
    }))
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
    }

    #[test]
    fn batch_icon_updates_single_tx_execution_and_stale_pruning() {
        let mut db = Database::open_in_memory().unwrap();
        db.upsert_apps(&[sample_app("keep", "Keep", AppSource::StartMenu, None)])
            .unwrap();

        let updated = db
            .batch_update_icon_hashes(&[("keep".to_string(), "h_keep".to_string())])
            .unwrap();
        assert_eq!(updated, 1);
        assert_eq!(db.list_apps().unwrap()[0].icon_hash.as_deref(), Some("h_keep"));

        let (u, aff) = db.record_execution("keep", Some("kp"), 1_700_000_000).unwrap();
        assert_eq!(u.launch_count, 1);
        assert_eq!(u.ewma_milli, 1000);
        assert!(aff.is_some());

        db.record_execution("removed_app", Some("rm"), 1_600_000_000).unwrap();
        let pruned = db.prune_stale_records(1_700_000_000, 90 * 86_400).unwrap();
        assert_eq!(pruned, 2);
        assert!(db.load_all_usage().unwrap().contains_key("keep"));
        assert!(!db.load_all_usage().unwrap().contains_key("removed_app"));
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
