//! アプリケーション検索エンジン（`nucleo-matcher` + Frecency ランキング）。

use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::Path;

use nucleo_matcher::{Config as NucleoConfig, Matcher, Utf32Str};

use crate::frecency::frecency_bonus;
use crate::model::{
    Action, AppEntry, AppSource, IconRef, SearchContext, SearchItem, UsageRecord, ACTION_LAUNCH,
    ACTION_LAUNCH_ELEVATED, ACTION_OPEN_DIR,
};

/// 完全一致（大文字小文字無視）時の加算ボーナス。
const EXACT_MATCH_BONUS: u32 = 120;
/// 前方一致（大文字小文字無視）時の加算ボーナス。
const PREFIX_MATCH_BONUS: u32 = 60;
/// 表示名フィールド一致時の優先度ボーナス。
const NAME_FIELD_BONUS: u32 = 20;
/// 別名・英語名フィールド一致時の優先度ボーナス。
const ALT_NAME_FIELD_BONUS: u32 = 10;
/// 実行ファイル名フィールド一致時の優先度ボーナス。
const EXEC_NAME_FIELD_BONUS: u32 = 0;

/// `nucleo-matcher` を用いたインメモリ高速アプリ検索エンジン。
pub struct SearchEngine {
    matcher: Matcher,
    needle_buf: Vec<char>,
    haystack_buf: Vec<char>,
    needle_norm_buf: String,
    haystack_norm_buf: String,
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
            needle_buf: Vec::with_capacity(64),
            haystack_buf: Vec::with_capacity(128),
            needle_norm_buf: String::with_capacity(64),
            haystack_norm_buf: String::with_capacity(128),
        }
    }

    /// 単一の `AppEntry` に対してクエリ照合および Frecency スコア計算を行う。
    ///
    /// - `query.trim()` が空の場合: `usage` に基づく Frecency スコアを返す（未使用なら `0`）。
    /// - クエリがある場合: `app.name`、`app.alt_names`、`exec_path` のファイル名それぞれに対して
    ///   日本語正規化（全角英数→半角、カタカナ/半角カナ→ひらがな）を施した上でファジーマッチを実行し、
    ///   完全一致・前方一致およびフィールド優先度を考慮した最高スコアに Frecency ボーナスを加算して返す。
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

        let norm_query = normalize_for_search(trimmed, &mut self.needle_norm_buf);
        if norm_query.is_empty() {
            return Some(bonus);
        }

        self.needle_buf.clear();
        let needle = Utf32Str::new(norm_query, &mut self.needle_buf);

        score_app_with_needle(
            &mut self.matcher,
            &mut self.haystack_buf,
            &mut self.haystack_norm_buf,
            norm_query,
            needle,
            app,
            bonus,
        )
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
        if ctx.max_results == 0 || apps.is_empty() {
            return Vec::new();
        }

        let trimmed = query.trim();
        let norm_query = normalize_for_search(trimmed, &mut self.needle_norm_buf);
        let mut scored: Vec<(u32, &AppEntry)> = if norm_query.is_empty() {
            apps.iter()
                .map(|app| {
                    let bonus = usage_map.get(&app.id).map_or(0, |u| {
                        frecency_bonus(u.launch_count, u.last_used_at, ctx.now_unix)
                    });
                    (bonus, app)
                })
                .collect()
        } else {
            // クエリ側の正規化および Utf32Str 変換を 1 回だけ行い、全アプリで使い回す
            self.needle_buf.clear();
            let needle = Utf32Str::new(norm_query, &mut self.needle_buf);
            let matcher = &mut self.matcher;
            let haystack_buf = &mut self.haystack_buf;
            let haystack_norm_buf = &mut self.haystack_norm_buf;

            let mut results = Vec::with_capacity(apps.len().min(ctx.max_results.saturating_mul(4)));
            for app in apps {
                let bonus = usage_map.get(&app.id).map_or(0, |u| {
                    frecency_bonus(u.launch_count, u.last_used_at, ctx.now_unix)
                });
                if let Some(score) = score_app_with_needle(
                    matcher,
                    haystack_buf,
                    haystack_norm_buf,
                    norm_query,
                    needle,
                    app,
                    bonus,
                ) {
                    results.push((score, app));
                }
            }
            results
        };

        let cmp_scored = |(score_a, app_a): &(u32, &AppEntry),
                          (score_b, app_b): &(u32, &AppEntry)| {
            score_b
                .cmp(score_a)
                .then_with(|| cmp_ignore_case(&app_a.name, &app_b.name))
                .then_with(|| app_a.name.cmp(&app_b.name))
                .then_with(|| app_a.id.cmp(&app_b.id))
        };

        if scored.len() > ctx.max_results {
            scored.select_nth_unstable_by(ctx.max_results, cmp_scored);
            scored.truncate(ctx.max_results);
        }
        scored.sort_unstable_by(cmp_scored);

        scored
            .into_iter()
            .map(|(score, app)| build_search_item(app, score, icons_dir))
            .collect()
    }
}

/// 事前に変換済みの `needle` と再利用バッファを使って単一アプリのスコアを計算する。
fn score_app_with_needle(
    matcher: &mut Matcher,
    haystack_buf: &mut Vec<char>,
    haystack_norm_buf: &mut String,
    norm_query: &str,
    needle: Utf32Str<'_>,
    app: &AppEntry,
    frecency_bonus: u32,
) -> Option<u32> {
    let mut best_match: Option<u32> = None;

    // 1. 表示名
    update_best_field_score(
        matcher,
        haystack_buf,
        haystack_norm_buf,
        &app.name,
        norm_query,
        needle,
        NAME_FIELD_BONUS,
        &mut best_match,
    );

    // 2. 別名・英語名
    for alt in &app.alt_names {
        update_best_field_score(
            matcher,
            haystack_buf,
            haystack_norm_buf,
            alt,
            norm_query,
            needle,
            ALT_NAME_FIELD_BONUS,
            &mut best_match,
        );
    }

    // 3. 実行ファイル名
    if let Some(exec_name) = app.exec_path.as_deref().and_then(extract_exec_file_name) {
        update_best_field_score(
            matcher,
            haystack_buf,
            haystack_norm_buf,
            exec_name,
            norm_query,
            needle,
            EXEC_NAME_FIELD_BONUS,
            &mut best_match,
        );
    }

    best_match.map(|score| score.saturating_add(frecency_bonus))
}

/// 単一フィールドに対して日本語正規化・ファジーマッチ・完全一致/前方一致ボーナスを計算し、`best` を更新する。
#[allow(clippy::too_many_arguments)]
fn update_best_field_score(
    matcher: &mut Matcher,
    haystack_buf: &mut Vec<char>,
    haystack_norm_buf: &mut String,
    raw_text: &str,
    norm_query: &str,
    needle: Utf32Str<'_>,
    field_bonus: u32,
    best: &mut Option<u32>,
) {
    let text = raw_text.trim();
    if text.is_empty() || norm_query.is_empty() {
        return;
    }

    let norm_text = normalize_for_search(text, haystack_norm_buf);
    if norm_text.is_empty() {
        return;
    }

    haystack_buf.clear();
    let haystack = Utf32Str::new(norm_text, haystack_buf);
    if let Some(raw_score) = matcher.fuzzy_match(haystack, needle) {
        let (is_exact, is_prefix) = eq_or_starts_with_ignore_case(norm_text, norm_query);
        let match_bonus = if is_exact {
            EXACT_MATCH_BONUS
        } else if is_prefix {
            PREFIX_MATCH_BONUS
        } else {
            0
        };
        let total = u32::from(raw_score)
            .saturating_add(match_bonus)
            .saturating_add(field_bonus);
        *best = Some(best.map_or(total, |prev| prev.max(total)));
    }
}

/// 日本語環境向けの検索正規化を行う（ASCII のみの場合はコピーせずそのまま返す）。
///
/// - 全角スペース（`U+3000`）→ 半角スペース
/// - 全角英数字・記号（`U+FF01..=U+FF5E`）→ 半角（大文字小文字は camelCase 判定のため保持）
/// - 全角カタカナ（`ァ`..=`ヶ`）→ ひらがな（`ぁ`..=`ゖ`）
/// - 半角カタカナ（濁点・半濁点結合、`ｰ` を含む）→ ひらがな / 全角長音符 `ー`
fn normalize_for_search<'a>(input: &'a str, buf: &'a mut String) -> &'a str {
    if input.is_ascii() {
        return input.trim();
    }

    buf.clear();
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{3000}' => buf.push(' '),
            '\u{FF01}'..='\u{FF5E}' => {
                if let Some(ascii) = char::from_u32((c as u32) - 0xFEE0) {
                    buf.push(ascii);
                }
            }
            // 全角カタカナ (ァ..=ヶ) -> ひらがな (ぁ..=ゖ)
            '\u{30A1}'..='\u{30F6}' => {
                if let Some(hira) = char::from_u32((c as u32) - 0x60) {
                    buf.push(hira);
                }
            }
            // 半角カタカナ -> ひらがな / 長音符（濁点・半濁点結合に対応）
            '\u{FF66}'..='\u{FF9F}' => {
                let next = chars.peek().copied();
                let (mapped, consumed_mark) = halfwidth_kana_to_hiragana(c, next);
                if consumed_mark {
                    chars.next();
                }
                buf.push(mapped);
            }
            _ => buf.push(c),
        }
    }

    buf.trim()
}

/// 半角カタカナ1文字（および後続の半角濁点 `ﾞ` / 半濁点 `ﾟ`）をひらがなへ変換する。
fn halfwidth_kana_to_hiragana(c: char, next: Option<char>) -> (char, bool) {
    let is_dakuten = next == Some('\u{FF9E}');
    let is_handakuten = next == Some('\u{FF9F}');

    if is_dakuten {
        let voiced = match c {
            'ｳ' => Some('ゔ'),
            'ｶ' => Some('が'),
            'ｷ' => Some('ぎ'),
            'ｸ' => Some('ぐ'),
            'ｹ' => Some('げ'),
            'ｺ' => Some('ご'),
            'ｻ' => Some('ざ'),
            'ｼ' => Some('じ'),
            'ｽ' => Some('ず'),
            'ｾ' => Some('ぜ'),
            'ｿ' => Some('ぞ'),
            'ﾀ' => Some('だ'),
            'ﾁ' => Some('ぢ'),
            'ﾂ' => Some('づ'),
            'ﾃ' => Some('で'),
            'ﾄ' => Some('ど'),
            'ﾊ' => Some('ば'),
            'ﾋ' => Some('び'),
            'ﾌ' => Some('ぶ'),
            'ﾍ' => Some('べ'),
            'ﾎ' => Some('ぼ'),
            _ => None,
        };
        if let Some(v) = voiced {
            return (v, true);
        }
    }

    if is_handakuten {
        let semi_voiced = match c {
            'ﾊ' => Some('ぱ'),
            'ﾋ' => Some('ぴ'),
            'ﾌ' => Some('ぷ'),
            'ﾍ' => Some('ぺ'),
            'ﾎ' => Some('ぽ'),
            _ => None,
        };
        if let Some(sv) = semi_voiced {
            return (sv, true);
        }
    }

    let base = match c {
        'ｦ' => 'を',
        'ｧ' => 'ぁ',
        'ｨ' => 'ぃ',
        'ｩ' => 'ぅ',
        'ｪ' => 'ぇ',
        'ｫ' => 'ぉ',
        'ｬ' => 'ゃ',
        'ｭ' => 'ゅ',
        'ｮ' => 'ょ',
        'ｯ' => 'っ',
        'ｰ' => 'ー',
        'ｱ' => 'あ',
        'ｲ' => 'い',
        'ｳ' => 'う',
        'ｴ' => 'え',
        'ｵ' => 'お',
        'ｶ' => 'か',
        'ｷ' => 'き',
        'ｸ' => 'く',
        'ｹ' => 'け',
        'ｺ' => 'こ',
        'ｻ' => 'さ',
        'ｼ' => 'し',
        'ｽ' => 'す',
        'ｾ' => 'せ',
        'ｿ' => 'そ',
        'ﾀ' => 'た',
        'ﾁ' => 'ち',
        'ﾂ' => 'つ',
        'ﾃ' => 'て',
        'ﾄ' => 'と',
        'ﾅ' => 'な',
        'ﾆ' => 'に',
        'ﾇ' => 'ぬ',
        'ﾈ' => 'ね',
        'ﾉ' => 'の',
        'ﾊ' => 'は',
        'ﾋ' => 'ひ',
        'ﾌ' => 'ふ',
        'ﾍ' => 'へ',
        'ﾎ' => 'ほ',
        'ﾏ' => 'ま',
        'ﾐ' => 'み',
        'ﾑ' => 'む',
        'ﾒ' => 'め',
        'ﾓ' => 'も',
        'ﾔ' => 'や',
        'ﾕ' => 'ゆ',
        'ﾖ' => 'よ',
        'ﾗ' => 'ら',
        'ﾘ' => 'り',
        'ﾙ' => 'る',
        'ﾚ' => 'れ',
        'ﾛ' => 'ろ',
        'ﾜ' => 'わ',
        'ﾝ' => 'ん',
        'ﾞ' => '゛',
        'ﾟ' => '゜',
        other => other,
    };
    (base, false)
}

/// 実行ファイルパスからファイル名部分を抽出する（Windows の `\` 区切りにも対応）。
fn extract_exec_file_name(path: &Path) -> Option<&str> {
    if let Some(raw) = path.to_str() {
        let trimmed = raw.trim_end_matches(['/', '\\']);
        let name = trimmed
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(trimmed)
            .trim();
        if !name.is_empty() {
            return Some(name);
        }
        return None;
    }
    path.file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

/// 大文字小文字を区別せず、`text` が `query` と `(完全一致, 前方一致)` かどうかをゼロアロケーションで判定する。
fn eq_or_starts_with_ignore_case(text: &str, query: &str) -> (bool, bool) {
    if text.is_ascii() && query.is_ascii() {
        let tb = text.as_bytes();
        let qb = query.as_bytes();
        if tb.len() < qb.len() {
            return (false, false);
        }
        let is_prefix = tb[..qb.len()].eq_ignore_ascii_case(qb);
        let is_exact = is_prefix && tb.len() == qb.len();
        return (is_exact, is_prefix);
    }

    let mut text_chars = text.chars().flat_map(char::to_lowercase);
    let mut query_chars = query.chars().flat_map(char::to_lowercase);

    loop {
        match (query_chars.next(), text_chars.next()) {
            (None, None) => return (true, true),
            (None, Some(_)) => return (false, true),
            (Some(_), None) => return (false, false),
            (Some(qc), Some(tc)) if qc == tc => continue,
            (Some(_), Some(_)) => return (false, false),
        }
    }
}

/// 大文字小文字を区別しない文字列比較（ゼロアロケーション）。
fn cmp_ignore_case(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        for (&ab, &bb) in a.as_bytes().iter().zip(b.as_bytes().iter()) {
            let ord = ab.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
            if ord != Ordering::Equal {
                return ord;
            }
        }
        return a.len().cmp(&b.len());
    }

    a.chars()
        .flat_map(char::to_lowercase)
        .cmp(b.chars().flat_map(char::to_lowercase))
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

    #[test]
    fn exact_and_prefix_matches_outrank_fuzzy_matches() {
        let mut engine = SearchEngine::new();
        let apps = vec![
            make_win32_app(
                "fuzzy",
                "Visual Studio Code",
                &[],
                r"C:\Apps\VSCode\vsc.exe",
                None,
            ),
            make_win32_app(
                "prefix",
                "Code Runner",
                &[],
                r"C:\Apps\Runner\runner.exe",
                None,
            ),
            make_win32_app("exact", "Code", &[], r"C:\Apps\Code\app.exe", None),
        ];

        let results =
            engine.search_apps("code", &apps, &HashMap::new(), &ctx(10), Path::new("/icons"));
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].id, "exact");
        assert_eq!(results[1].id, "prefix");
        assert_eq!(results[2].id, "fuzzy");
        assert!(results[0].score > results[1].score);
        assert!(results[1].score > results[2].score);
    }

    #[test]
    fn field_priority_prefers_name_over_alt_and_exec() {
        let mut engine = SearchEngine::new();
        let apps = vec![
            make_win32_app("by_exec", "Editor Tool", &[], r"C:\Tools\nova.exe", None),
            make_win32_app(
                "by_alt",
                "テキスト編集",
                &["nova"],
                r"C:\Tools\editor.exe",
                None,
            ),
            make_win32_app("by_name", "Nova", &[], r"C:\Tools\app.exe", None),
        ];

        let results =
            engine.search_apps("nova", &apps, &HashMap::new(), &ctx(10), Path::new("/icons"));
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].id, "by_name");
        assert_eq!(results[1].id, "by_alt");
        assert_eq!(results[2].id, "by_exec");
    }

    #[test]
    fn empty_fields_and_blank_entries_are_safely_guarded() {
        let mut engine = SearchEngine::new();
        let blank_app = make_win32_app("blank", "   ", &["", "  "], "   ", None);

        assert_eq!(engine.score_app("test", &blank_app, None, NOW), None);
        assert_eq!(engine.score_app("   ", &blank_app, None, NOW), Some(0));

        let empty_results =
            engine.search_apps("test", &[], &HashMap::new(), &ctx(10), Path::new("/icons"));
        assert!(empty_results.is_empty());

        let zero_limit = engine.search_apps(
            "test",
            &[blank_app],
            &HashMap::new(),
            &ctx(0),
            Path::new("/icons"),
        );
        assert!(zero_limit.is_empty());
    }

    #[test]
    fn windows_exec_path_matches_filename_cleanly() {
        let mut engine = SearchEngine::new();
        let app = make_win32_app(
            "win_code",
            "Editor",
            &[],
            r"C:\Program Files\VSCode\Code.exe",
            None,
        );

        assert!(engine.score_app("Code.exe", &app, None, NOW).is_some());
        // ディレクトリ名部分には誤ってマッチしない
        assert!(engine.score_app("Program Files", &app, None, NOW).is_none());
    }

    #[test]
    fn search_300_apps_completes_within_10ms() {
        use std::time::{Duration, Instant};

        let mut engine = SearchEngine::new();
        let mut apps = Vec::with_capacity(300);
        let mut usage = HashMap::new();

        for i in 0..300usize {
            let id = format!("app_{i:03}");
            let name = match i % 5 {
                0 => format!("Visual Studio Code {i}"),
                1 => format!("Browser Suite {i}"),
                2 => format!("電卓ユーティリティ {i}"),
                3 => format!("Terminal Multiplexer {i}"),
                _ => format!("System Monitor {i}"),
            };
            let alt = format!("AliasApp{i}");
            let exec = format!(r"C:\Program Files\Vendor{i}\app_{i:03}.exe");
            apps.push(make_win32_app(&id, &name, &[&alt], &exec, Some("iconhash")));

            if i % 4 == 0 {
                usage.insert(
                    id.clone(),
                    UsageRecord {
                        item_id: id,
                        launch_count: (i as u64 % 20) + 1,
                        last_used_at: NOW - (i as i64 * 1_000),
                    },
                );
            }
        }

        let context = ctx(12);
        let icons = Path::new("/icons");
        let budget = Duration::from_millis(10);

        for query in ["vsc", "browser", "電卓", "app_250", ""] {
            let start = Instant::now();
            let results = engine.search_apps(query, &apps, &usage, &context, icons);
            let elapsed = start.elapsed();

            assert!(
                elapsed <= budget,
                "query={query:?} took {elapsed:?}, exceeding 10ms budget"
            );
            assert!(
                !results.is_empty(),
                "query={query:?} should match at least one dummy app"
            );
            assert!(results.len() <= context.max_results);
        }
    }

    #[test]
    fn japanese_kana_and_fullwidth_normalization_matches() {
        let mut engine = SearchEngine::new();
        let apps = vec![
            make_store_app(
                "terminal",
                "ターミナル",
                &["Windows Terminal", "wt"],
                "Microsoft.WindowsTerminal_8wekyb3d8bbwe!App",
            ),
            make_store_app(
                "discord",
                "ディスコード",
                &["Discord"],
                "Discord.Discord!App",
            ),
            make_win32_app(
                "vscode",
                "Visual Studio Code",
                &[],
                r"C:\Programs\VSCode\Code.exe",
                None,
            ),
            make_win32_app(
                "memo",
                "めもちょう",
                &[],
                r"C:\Windows\notepad.exe",
                None,
            ),
        ];

        // ひらがな -> カタカナ（完全一致としてトップ）
        let r1 = engine.search_apps("たーみなる", &apps, &HashMap::new(), &ctx(10), Path::new("/icons"));
        assert_eq!(r1.len(), 1);
        assert_eq!(r1[0].id, "terminal");

        // カタカナ -> ひらがな
        let r2 = engine.search_apps("メモチョウ", &apps, &HashMap::new(), &ctx(10), Path::new("/icons"));
        assert_eq!(r2.len(), 1);
        assert_eq!(r2[0].id, "memo");

        // 半角カタカナ（濁点・長音符含む） -> 全角カタカナ
        let r3 = engine.search_apps("ﾀｰﾐﾅﾙ", &apps, &HashMap::new(), &ctx(10), Path::new("/icons"));
        assert_eq!(r3.len(), 1);
        assert_eq!(r3[0].id, "terminal");

        let r4 = engine.search_apps("ﾃﾞｨｽｺｰﾄﾞ", &apps, &HashMap::new(), &ctx(10), Path::new("/icons"));
        assert_eq!(r4.len(), 1);
        assert_eq!(r4[0].id, "discord");

        // 全角英数・全角スペース -> 半角英数アプリ
        let r5 = engine.search_apps("ｖｓ　ｃｏｄｅ", &apps, &HashMap::new(), &ctx(10), Path::new("/icons"));
        assert_eq!(r5.len(), 1);
        assert_eq!(r5[0].id, "vscode");

        // 全角スペースのみのクエリは空クエリ扱い
        let r6 = engine.search_apps("　　", &apps, &HashMap::new(), &ctx(10), Path::new("/icons"));
        assert_eq!(r6.len(), 4);
    }
}
