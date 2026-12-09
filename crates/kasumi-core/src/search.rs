//! アプリケーション検索エンジン（`nucleo-matcher` + Frecency ランキング）。

use std::collections::HashMap;
use std::path::Path;

use nucleo_matcher::{Config as NucleoConfig, Matcher, Utf32Str};

use crate::frecency::frecency_bonus;
use crate::model::{
    Action, AppEntry, AppSource, IconRef, SearchContext, SearchItem, UsageRecord, ACTION_LAUNCH,
    ACTION_LAUNCH_ELEVATED, ACTION_OPEN_DIR,
};

/// `nucleo-matcher` を用いたインメモリ高速アプリ検索エンジン。
pub struct SearchEngine {
    matcher: Matcher,
}

impl Default for SearchEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl SearchEngine {
    /// デフォルト設定で `SearchEngine` を生成する。
    pub fn new() -> Self {
        Self {
            matcher: Matcher::new(NucleoConfig::DEFAULT),
        }
    }

    /// 単一の `AppEntry` に対してクエリ照合および Frecency スコア計算を行う。
    ///
    /// - `query.trim()` が空の場合: `usage` に基づく Frecency スコアを返す（未使用なら `0`）。
    /// - クエリがある場合: `app.name`、`app.alt_names`、`exec_path` のファイル名それぞれに対して
    ///   ファジーマッチを実行し、最高スコアに Frecency ボーナスを加算して返す。
    ///   どのフィールドにも一致しなければ `None` を返す。
    pub fn score_app(
        &mut self,
        query: &str,
        app: &AppEntry,
        usage: Option<&UsageRecord>,
        now_unix: i64,
    ) -> Option<u32> {
        let trimmed = query.trim();
        let bonus = usage.map_or(0, |u| {
            frecency_bonus(u.launch_count, u.last_used_at, now_unix)
        });

        if trimmed.is_empty() {
            return Some(bonus);
        }

        let mut needle_buf = Vec::new();
        let needle = Utf32Str::new(trimmed, &mut needle_buf);
        let mut haystack_buf = Vec::new();
        let mut best_match: Option<u32> = None;

        let mut match_field = |text: &str, best: &mut Option<u32>| {
            if text.is_empty() {
                return;
            }
            haystack_buf.clear();
            let haystack = Utf32Str::new(text, &mut haystack_buf);
            if let Some(score) = self.matcher.fuzzy_match(haystack, needle) {
                let score = u32::from(score);
                *best = Some(best.map_or(score, |prev| prev.max(score)));
            }
        };

        // 1. 表示名
        match_field(&app.name, &mut best_match);

        // 2. 別名・英語名
        for alt in &app.alt_names {
            match_field(alt, &mut best_match);
        }

        // 3. 実行ファイル名
        if let Some(exec_name) = app
            .exec_path
            .as_deref()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
        {
            match_field(exec_name, &mut best_match);
        }

        best_match.map(|score| score.saturating_add(bonus))
    }

    /// アプリ一覧をクエリと Frecency に基づいて検索し、`SearchItem` リストを返す。
    ///
    /// - クエリが空の場合: Frecency 降順（同点時は名前昇順）で最大 `ctx.max_results` 件返す。
    /// - クエリがある場合: ファジーマッチ + Frecency ボーナスの降順（同点時は名前昇順）で
    ///   最大 `ctx.max_results` 件返す。
    pub fn search_apps(
        &mut self,
        query: &str,
        apps: &[AppEntry],
        usage_map: &HashMap<String, UsageRecord>,
        ctx: &SearchContext,
        icons_dir: &Path,
    ) -> Vec<SearchItem> {
        if ctx.max_results == 0 {
            return Vec::new();
        }

        let mut scored: Vec<(u32, &AppEntry)> = apps
            .iter()
            .filter_map(|app| {
                let usage = usage_map.get(&app.id);
                self.score_app(query, app, usage, ctx.now_unix)
                    .map(|score| (score, app))
            })
            .collect();

        scored.sort_by(|(score_a, app_a), (score_b, app_b)| {
            score_b
                .cmp(score_a)
                .then_with(|| app_a.name.to_lowercase().cmp(&app_b.name.to_lowercase()))
                .then_with(|| app_a.name.cmp(&app_b.name))
                .then_with(|| app_a.id.cmp(&app_b.id))
        });

        scored.truncate(ctx.max_results);

        scored
            .into_iter()
            .map(|(score, app)| build_search_item(app, score, icons_dir))
            .collect()
    }
}

fn build_search_item(app: &AppEntry, score: u32, icons_dir: &Path) -> SearchItem {
    let subtitle = if let Some(exec_path) = &app.exec_path {
        Some(exec_path.to_string_lossy().into_owned())
    } else if matches!(app.source, AppSource::StoreApp) {
        Some("Store App".to_string())
    } else {
        None
    };

    let icon = app
        .icon_hash
        .as_deref()
        .filter(|h| !h.is_empty())
        .map(|hash| IconRef::CachePath(icons_dir.join(format!("{hash}.png"))));

    let mut actions = vec![Action {
        id: ACTION_LAUNCH.to_string(),
        label: "起動".to_string(),
    }];

    if matches!(app.source, AppSource::StartMenu | AppSource::CustomDir) {
        actions.push(Action {
            id: ACTION_LAUNCH_ELEVATED.to_string(),
            label: "管理者として実行".to_string(),
        });
        actions.push(Action {
            id: ACTION_OPEN_DIR.to_string(),
            label: "インストール先を開く".to_string(),
        });
    }

    SearchItem {
        id: app.id.clone(),
        provider_id: "apps".to_string(),
        title: app.name.clone(),
        subtitle,
        icon,
        score,
        actions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const NOW: i64 = 1_700_000_000;

    fn make_win32_app(
        id: &str,
        name: &str,
        alt_names: &[&str],
        exec_path: &str,
        icon_hash: Option<&str>,
    ) -> AppEntry {
        AppEntry {
            id: id.to_string(),
            name: name.to_string(),
            alt_names: alt_names.iter().map(|s| s.to_string()).collect(),
            exec_path: Some(PathBuf::from(exec_path)),
            launch_args: None,
            working_dir: None,
            aumid: None,
            icon_hash: icon_hash.map(ToString::to_string),
            source: AppSource::StartMenu,
            updated_at: NOW,
        }
    }

    fn make_store_app(id: &str, name: &str, alt_names: &[&str], aumid: &str) -> AppEntry {
        AppEntry {
            id: id.to_string(),
            name: name.to_string(),
            alt_names: alt_names.iter().map(|s| s.to_string()).collect(),
            exec_path: None,
            launch_args: None,
            working_dir: None,
            aumid: Some(aumid.to_string()),
            icon_hash: None,
            source: AppSource::StoreApp,
            updated_at: NOW,
        }
    }

    fn ctx(max_results: usize) -> SearchContext {
        SearchContext {
            max_results,
            now_unix: NOW,
        }
    }

    #[test]
    fn fuzzy_match_by_name() {
        let mut engine = SearchEngine::new();
        let apps = vec![
            make_win32_app(
                "vscode",
                "Visual Studio Code",
                &[],
                r"C:\Programs\VSCode\Code.exe",
                Some("abc123"),
            ),
            make_win32_app(
                "notepad",
                "Notepad",
                &[],
                r"C:\Windows\notepad.exe",
                None,
            ),
        ];

        let results = engine.search_apps("vsc", &apps, &HashMap::new(), &ctx(10), Path::new("/icons"));
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, "vscode");
        assert_eq!(results[0].provider_id, "apps");
        assert_eq!(
            results[0].subtitle.as_deref(),
            Some(r"C:\Programs\VSCode\Code.exe")
        );
        assert_eq!(
            results[0].icon,
            Some(IconRef::CachePath(PathBuf::from("/icons/abc123.png")))
        );
        assert_eq!(results[0].actions.len(), 3);
        assert_eq!(results[0].actions[0].id, ACTION_LAUNCH);
        assert_eq!(results[0].actions[1].id, ACTION_LAUNCH_ELEVATED);
        assert_eq!(results[0].actions[2].id, ACTION_OPEN_DIR);
    }

    #[test]
    fn match_by_alt_name() {
        let mut engine = SearchEngine::new();
        let apps = vec![make_store_app(
            "calc",
            "電卓",
            &["Calculator", "calc"],
            "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
        )];

        let results = engine.search_apps("calcul", &apps, &HashMap::new(), &ctx(10), Path::new("/icons"));
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].id, "calc");
        assert_eq!(results[0].subtitle.as_deref(), Some("Store App"));
        assert_eq!(results[0].icon, None);
        assert_eq!(results[0].actions.len(), 1);
        assert_eq!(results[0].actions[0].id, ACTION_LAUNCH);
    }

    #[test]
    fn match_by_exec_filename() {
        let mut engine = SearchEngine::new();
        let apps = vec![make_win32_app(
            "terminal",
            "Windows Terminal",
            &[],
            "/usr/bin/wt.exe",
            None,
        )];

        let score = engine.score_app("wt.exe", &apps[0], None, NOW);
        assert!(score.is_some());

        let miss = engine.score_app("zzzzzz", &apps[0], None, NOW);
        assert!(miss.is_none());
    }

    #[test]
    fn frecency_influences_ranking() {
        let mut engine = SearchEngine::new();
        let apps = vec![
            make_win32_app("app_a", "Browser Alpha", &[], "/bin/alpha.exe", None),
            make_win32_app("app_b", "Browser Beta", &[], "/bin/beta.exe", None),
        ];

        let mut usage = HashMap::new();
        usage.insert(
            "app_b".to_string(),
            UsageRecord {
                item_id: "app_b".to_string(),
                launch_count: 10,
                last_used_at: NOW - 60,
            },
        );

        let results = engine.search_apps("browser", &apps, &usage, &ctx(10), Path::new("/icons"));
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].id, "app_b");
        assert_eq!(results[1].id, "app_a");
        assert!(results[0].score > results[1].score);
    }

    #[test]
    fn empty_query_sorts_by_frecency_then_name_and_respects_limit() {
        let mut engine = SearchEngine::new();
        let apps = vec![
            make_win32_app("z", "Zebra", &[], "/bin/z.exe", None),
            make_win32_app("a", "Alpha", &[], "/bin/a.exe", None),
            make_win32_app("m", "Middle", &[], "/bin/m.exe", None),
            make_win32_app("b", "Bravo", &[], "/bin/b.exe", None),
        ];

        let mut usage = HashMap::new();
        usage.insert(
            "z".to_string(),
            UsageRecord {
                item_id: "z".to_string(),
                launch_count: 3,
                last_used_at: NOW - 10,
            },
        );
        usage.insert(
            "m".to_string(),
            UsageRecord {
                item_id: "m".to_string(),
                launch_count: 1,
                last_used_at: NOW - 10,
            },
        );

        let results = engine.search_apps("   ", &apps, &usage, &ctx(3), Path::new("/icons"));
        assert_eq!(results.len(), 3);
        // Frecency 順: z (3回) -> m (1回) -> 未使用は名前昇順で a ("Alpha")
        assert_eq!(results[0].id, "z");
        assert_eq!(results[1].id, "m");
        assert_eq!(results[2].id, "a");
        assert_eq!(results[2].score, 0);
    }
}
