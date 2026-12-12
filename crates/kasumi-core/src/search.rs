//! アプリケーション検索エンジン（`nucleo-matcher` + Frecency ランキング）。

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use nucleo_matcher::{Config as NucleoConfig, Matcher, Utf32Str};

use crate::config::matches_exclusion_rule;
#[allow(unused_imports)]
use crate::frecency::{frecency_bonus, frecency_empty_score, query_affinity_bonus};
use crate::model::{
    Action, AppEntry, AppSource, IconRef, QueryAffinityRecord, SearchContext, SearchItem,
    UsageRecord, ACTION_COPY_PATH, ACTION_LAUNCH, ACTION_LAUNCH_ELEVATED, ACTION_OPEN_DIR,
};
use crate::romaji::{builtin_japanese_synonyms, romaji_to_hiragana, romaji_to_hiragana_exact_n};

/// 完全一致（大文字小文字無視）時の加算ボーナス。
const EXACT_MATCH_BONUS: u32 = 120;
/// 単語境界・CamelCase 頭文字（Acronym）一致時の加算ボーナス。
const ACRONYM_MATCH_BONUS: u32 = 75;
const ACRONYM_MATCH_BONUS_SHORT: u32 = 45;
/// 前方一致（大文字小文字無視）時の加算ボーナス。
const PREFIX_MATCH_BONUS: u32 = 60;
/// エイリアス完全一致時の加算ボーナス。
const ALIAS_EXACT_BONUS: u32 = 320;
/// エイリアス前方一致時の加算ボーナス。
const ALIAS_PREFIX_BONUS: u32 = 180;
/// 表示名フィールド一致時の優先度ボーナス。
const NAME_FIELD_BONUS: u32 = 20;
/// 別名・英語名・内蔵シノニム一致時の優先度ボーナス。
const ALT_NAME_FIELD_BONUS: u32 = 10;
/// 実行ファイル名・ステム一致時の優先度ボーナス。
const EXEC_NAME_FIELD_BONUS: u32 = 0;

/// クエリ文字列を正規化＋小文字化して親和性 DB やエイリアス照合用のキーへ変換する。
pub fn normalize_query_key(input: &str) -> String {
    let mut buf = String::new();
    normalize_for_search(input, &mut buf).to_lowercase()
}

/// 検索時の拡張オプション（Query-Item Affinity・エイリアス・ピン留め・除外ルール）。
#[derive(Default, Clone, Copy)]
pub struct SearchOptions<'a> {
    pub query_affinity: Option<&'a BTreeMap<String, Vec<QueryAffinityRecord>>>,
    pub aliases: Option<&'a BTreeMap<String, String>>,
    pub pinned_apps: &'a [String],
    pub excluded_apps: &'a [String],
}

/// `nucleo-matcher` を用いたインメモリ高速アプリ検索エンジン。
pub struct SearchEngine {
    matcher: Matcher,
    needle_buf: Vec<char>,
    romaji_needle_buf: Vec<char>,
    romaji_exact_needle_buf: Vec<char>,
    haystack_buf: Vec<char>,
    needle_norm_buf: String,
    haystack_norm_buf: String,
}

impl Default for SearchEngine {
    fn default() -> Self {
        Self::new()
    }
}

struct PreparedToken {
    norm: String,
    romaji: Option<String>,
    romaji_exact_n: Option<String>,
}

impl PreparedToken {
    fn from_normalized(norm_str: &str) -> Self {
        Self {
            norm: norm_str.to_string(),
            romaji: romaji_to_hiragana(norm_str).map(|s| normalize_prolonged_vowels(&s)),
            romaji_exact_n: romaji_to_hiragana_exact_n(norm_str).map(|s| normalize_prolonged_vowels(&s)),
        }
    }
}

struct PreparedQuery {
    full: PreparedToken,
    tokens: Vec<PreparedToken>,
}

impl PreparedQuery {
    fn parse(trimmed: &str, norm_buf: &mut String) -> Option<Self> {
        if trimmed.is_empty() {
            return None;
        }
        let norm = normalize_for_search(trimmed, norm_buf);
        if norm.is_empty() {
            return None;
        }
        let full = PreparedToken::from_normalized(norm);
        let parts: Vec<&str> = full.norm.split_whitespace().collect();
        let tokens = if parts.len() >= 2 {
            parts.into_iter().map(PreparedToken::from_normalized).collect()
        } else {
            Vec::new()
        };
        Some(Self { full, tokens })
    }
}

impl SearchEngine {
    /// デフォルト設定で `SearchEngine` を生成する。
    pub fn new() -> Self {
        Self {
            matcher: Matcher::new(NucleoConfig::DEFAULT),
            needle_buf: Vec::with_capacity(64),
            romaji_needle_buf: Vec::with_capacity(64),
            romaji_exact_needle_buf: Vec::with_capacity(64),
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
        let bonus = usage.map_or(0, |u| {
            crate::frecency::frecency_bonus_record(u, now_unix)
        });
        let Some(pq) = PreparedQuery::parse(query.trim(), &mut self.needle_norm_buf) else {
            return Some(bonus);
        };
        let raw = self.score_app_prepared(&pq, app)?;
        Some(raw.saturating_add(bonus))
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
        self.search_apps_with_options(
            query,
            apps,
            usage_map,
            SearchOptions::default(),
            ctx,
            icons_dir,
        )
    }

    /// 拡張オプション（Query-Item Affinity・エイリアス・ピン留め・除外ルール）付きで検索する。
    pub fn search_apps_with_options(
        &mut self,
        query: &str,
        apps: &[AppEntry],
        usage_map: &HashMap<String, UsageRecord>,
        opts: SearchOptions<'_>,
        ctx: &SearchContext,
        icons_dir: &Path,
    ) -> Vec<SearchItem> {
        if ctx.max_results == 0 || apps.is_empty() {
            return Vec::new();
        }

        let pq_opt = PreparedQuery::parse(query.trim(), &mut self.needle_norm_buf);
        let mut scored: Vec<(u32, &AppEntry)> = match pq_opt {
            None => self.collect_empty_query_scores(apps, usage_map, &opts, ctx.now_unix),
            Some(pq) => self.collect_query_scores(&pq, apps, usage_map, &opts, ctx),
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

    fn collect_empty_query_scores<'a>(
        &mut self,
        apps: &'a [AppEntry],
        usage_map: &HashMap<String, UsageRecord>,
        opts: &SearchOptions<'_>,
        now_unix: i64,
    ) -> Vec<(u32, &'a AppEntry)> {
        let norm_pins: Vec<String> = opts
            .pinned_apps
            .iter()
            .map(|p| normalize_query_key(p))
            .filter(|p| !p.is_empty())
            .collect();

        let mut out = Vec::with_capacity(apps.len());
        for app in apps {
            if is_app_excluded(app, opts.excluded_apps) {
                continue;
            }
            let pin_pos = norm_pins
                .iter()
                .position(|pin| app_matches_target(app, pin, &mut self.haystack_norm_buf));
            let score = if let Some(idx) = pin_pos {
                u32::MAX - (idx as u32).min(u32::MAX / 4)
            } else {
                usage_map.get(&app.id).map_or(0, |u| {
                    crate::frecency::frecency_empty_score_record(u, now_unix)
                })
            };
            out.push((score, app));
        }
        out
    }

    fn collect_query_scores<'a>(
        &mut self,
        pq: &PreparedQuery,
        apps: &'a [AppEntry],
        usage_map: &HashMap<String, UsageRecord>,
        opts: &SearchOptions<'_>,
        ctx: &SearchContext,
    ) -> Vec<(u32, &'a AppEntry)> {
        let matching_aliases = build_matching_aliases(opts.aliases, &pq.full.norm);
        let affinity_bonuses = build_affinity_bonuses(opts.query_affinity, &pq.full.norm, ctx.now_unix);

        let mut results = Vec::with_capacity(apps.len().min(ctx.max_results.saturating_mul(4)));
        for app in apps {
            if is_app_excluded(app, opts.excluded_apps) {
                continue;
            }
            let field_score = self.score_app_prepared(pq, app);
            let alias_hit = best_alias_for_app(app, &matching_aliases, &mut self.haystack_norm_buf);
            let base = match (field_score, alias_hit) {
                (Some(fs), Some((bonus, floor))) => Some(fs.saturating_add(bonus).max(floor)),
                (Some(fs), None) => Some(fs),
                (None, Some((_, floor))) => Some(floor),
                (None, None) => None,
            };
            if let Some(base_score) = base {
                let frec = usage_map.get(&app.id).map_or(0, |u| {
                    crate::frecency::frecency_bonus_record(u, ctx.now_unix)
                });
                let aff = affinity_bonuses.get(app.id.as_str()).copied().unwrap_or(0);
                results.push((base_score.saturating_add(frec).saturating_add(aff), app));
            }
        }
        results
    }

    fn score_app_prepared(&mut self, pq: &PreparedQuery, app: &AppEntry) -> Option<u32> {
        let full_score = self.score_token_on_app(&pq.full, app);
        if pq.tokens.is_empty() {
            return full_score;
        }

        let mut token_sum: u64 = 0;
        let mut all_matched = true;
        for tok in &pq.tokens {
            match self.score_token_on_app(tok, app) {
                Some(s) => token_sum += u64::from(s),
                None => {
                    all_matched = false;
                    break;
                }
            }
        }

        let and_score = if all_matched {
            let k = pq.tokens.len() as u64;
            Some(((token_sum * 3) / (2 + k)) as u32)
        } else {
            None
        };

        match (full_score, and_score) {
            (Some(f), Some(a)) => Some(f.max(a)),
            (Some(f), None) => Some(f),
            (None, Some(a)) => Some(a),
            (None, None) => None,
        }
    }

    fn score_token_on_app(&mut self, tok: &PreparedToken, app: &AppEntry) -> Option<u32> {
        self.needle_buf.clear();
        let needle = Utf32Str::new(&tok.norm, &mut self.needle_buf);
        self.romaji_needle_buf.clear();
        let romaji = tok
            .romaji
            .as_deref()
            .map(|r| (r, Utf32Str::new(r, &mut self.romaji_needle_buf)));
        self.romaji_exact_needle_buf.clear();
        let romaji_exact = tok
            .romaji_exact_n
            .as_deref()
            .filter(|r| Some(*r) != tok.romaji.as_deref())
            .map(|r| (r, Utf32Str::new(r, &mut self.romaji_exact_needle_buf)));
        let romaji_alts = [romaji, romaji_exact];

        let mut best: Option<u32> = None;
        let exec_name = app.exec_path.as_deref().and_then(extract_exec_file_name);
        let exec_stem = exec_name.and_then(extract_exec_stem);

        update_best_field_score(
            &mut self.matcher,
            &mut self.haystack_buf,
            &mut self.haystack_norm_buf,
            &app.name,
            &tok.norm,
            needle,
            &romaji_alts,
            NAME_FIELD_BONUS,
            &mut best,
        );
        for alt in &app.alt_names {
            update_best_field_score(
                &mut self.matcher,
                &mut self.haystack_buf,
                &mut self.haystack_norm_buf,
                alt,
                &tok.norm,
                needle,
                &romaji_alts,
                ALT_NAME_FIELD_BONUS,
                &mut best,
            );
        }
        for syn in builtin_japanese_synonyms(&app.name, exec_stem.or(exec_name)) {
            update_best_field_score(
                &mut self.matcher,
                &mut self.haystack_buf,
                &mut self.haystack_norm_buf,
                syn,
                &tok.norm,
                needle,
                &romaji_alts,
                ALT_NAME_FIELD_BONUS,
                &mut best,
            );
        }
        for ef in [exec_name, exec_stem].into_iter().flatten() {
            update_best_field_score(
                &mut self.matcher,
                &mut self.haystack_buf,
                &mut self.haystack_norm_buf,
                ef,
                &tok.norm,
                needle,
                &romaji_alts,
                EXEC_NAME_FIELD_BONUS,
                &mut best,
            );
        }
        best
    }
}

#[allow(clippy::too_many_arguments)]
fn update_best_field_score(
    matcher: &mut Matcher,
    haystack_buf: &mut Vec<char>,
    haystack_norm_buf: &mut String,
    raw_text: &str,
    norm_query: &str,
    needle: Utf32Str<'_>,
    romaji_alts: &[Option<(&str, Utf32Str<'_>)>],
    field_bonus: u32,
    best: &mut Option<u32>,
) {
    let text = raw_text.trim();
    if text.is_empty() || norm_query.is_empty() { return; }
    let norm_text = normalize_for_search(text, haystack_norm_buf);
    if norm_text.is_empty() { return; }
    haystack_buf.clear();
    let haystack = Utf32Str::new(norm_text, haystack_buf);
    if let Some(raw_score) = matcher.fuzzy_match(haystack, needle) {
        let (is_exact, is_prefix) = eq_or_starts_with_ignore_case(norm_text, norm_query);
        let acr = if acronym_matches(text, norm_query) {
            if norm_query.chars().count() <= 2 { ACRONYM_MATCH_BONUS_SHORT } else { ACRONYM_MATCH_BONUS }
        } else {
            0
        };
        let pre = if is_prefix { PREFIX_MATCH_BONUS } else { 0 };
        let mb = if is_exact { EXACT_MATCH_BONUS } else { acr.max(pre) };
        let total = u32::from(raw_score).saturating_add(mb).saturating_add(field_bonus);
        *best = Some(best.map_or(total, |prev| prev.max(total)));
    }
    if !norm_text.is_ascii() {
        for &(rs, rn) in romaji_alts.iter().flatten() {
            if let Some(raw_score) = matcher.fuzzy_match(haystack, rn) {
                let (ex, pr) = eq_or_starts_with_ignore_case(norm_text, rs);
                let mb = if ex { EXACT_MATCH_BONUS } else if pr { PREFIX_MATCH_BONUS } else { 0 };
                let total = u32::from(raw_score).saturating_add(mb).saturating_add(field_bonus);
                *best = Some(best.map_or(total, |prev| prev.max(total)));
            }
        }
    }
}


fn build_matching_aliases(aliases: Option<&BTreeMap<String, String>>, norm_q: &str) -> Vec<(String, u32, u32)> {
    let Some(map) = aliases else { return Vec::new() };
    let mut out = Vec::new();
    for (k, v) in map {
        let (nk, nv) = (normalize_query_key(k), normalize_query_key(v));
        if nk.is_empty() || nv.is_empty() { continue; }
        let (ex, pr) = eq_or_starts_with_ignore_case(&nk, norm_q);
        if ex { out.push((nv, ALIAS_EXACT_BONUS, 100 + ALIAS_EXACT_BONUS)); }
        else if pr { out.push((nv, ALIAS_PREFIX_BONUS, 80 + ALIAS_PREFIX_BONUS)); }
    }
    out
}

fn best_alias_for_app(app: &AppEntry, aliases: &[(String, u32, u32)], buf: &mut String) -> Option<(u32, u32)> {
    let mut best: Option<(u32, u32)> = None;
    for (t, b, f) in aliases {
        if app_matches_target(app, t, buf) {
            best = Some(match best { Some((pb, pf)) if pb >= *b => (pb, pf), _ => (*b, *f) });
        }
    }
    best
}

fn build_affinity_bonuses<'a>(qa: Option<&'a BTreeMap<String, Vec<QueryAffinityRecord>>>, norm_q: &str, now: i64) -> HashMap<&'a str, u32> {
    let mut bonuses = HashMap::new();
    let Some(aff_map) = qa else { return bonuses; };
    let qk = norm_q.to_lowercase();
    if qk.is_empty() {
        return bonuses;
    }
    let qk_len = qk.chars().count();
    for (sq, records) in aff_map.range(qk.clone()..) {
        if !sq.starts_with(&qk) {
            break;
        }
        let sq_len = sq.chars().count();
        for rec in records {
            let b = crate::frecency::query_affinity_bonus_record(rec, now, qk_len, sq_len);
            if b > 0 {
                let entry = bonuses.entry(rec.item_id.as_str()).or_insert(0u32);
                if b > *entry {
                    *entry = b;
                }
            }
        }
    }
    bonuses
}

fn acronym_matches(raw_text: &str, query: &str) -> bool {
    let mut q = query.chars().flat_map(char::to_lowercase);
    let (Some(q0), Some(q1)) = (q.next(), q.next()) else { return false };
    let (mut target, mut stage) = (q0, 0u8);
    let mut it = raw_text.chars().peekable();
    let mut prev: Option<char> = None;
    while let Some(c) = it.next() {
        let next = it.peek().copied();
        let init = c.is_alphanumeric() && match prev {
            None => true,
            Some(p) if !p.is_alphanumeric() => true,
            Some(p) if p.is_ascii_lowercase() && c.is_ascii_uppercase() => true,
            Some(p) if p.is_ascii_uppercase() && c.is_ascii_uppercase() && next.is_some_and(|n| n.is_ascii_lowercase()) => true,
            Some(p) if p.is_ascii_digit() != c.is_ascii_digit() => true,
            _ => false,
        };
        prev = Some(c);
        if init && c.to_lowercase().any(|lc| lc == target) {
            if stage == 0 { target = q1; stage = 1; }
            else if let Some(nq) = q.next() { target = nq; } else { return true; }
        }
    }
    false
}

pub fn compute_highlight_char_mask(title: &str, query: &str) -> Vec<bool> {
    let tc: Vec<char> = title.chars().collect();
    let mut mask = vec![false; tc.len()];
    let qt = query.trim();
    if tc.is_empty() || qt.is_empty() { return mask; }
    let (mut nc, mut rg, mut i) = (Vec::with_capacity(tc.len()), Vec::with_capacity(tc.len()), 0);
    while i < tc.len() {
        let c = tc[i];
        match c {
            '\u{3000}' => { nc.push(' '); rg.push((i, i + 1)); }
            '\u{FF01}'..='\u{FF5E}' => if let Some(a) = char::from_u32((c as u32) - 0xFEE0) { nc.push(a.to_ascii_lowercase()); rg.push((i, i + 1)); },
            '\u{30A1}'..='\u{30F6}' => if let Some(h) = char::from_u32((c as u32) - 0x60) { nc.push(h); rg.push((i, i + 1)); },
            '\u{FF66}'..='\u{FF9F}' => {
                let (m, used) = halfwidth_kana_to_hiragana(c, tc.get(i + 1).copied());
                let end = if used { i + 2 } else { i + 1 };
                let out_c = if m == 'ー' { prolonged_vowel_for(nc.last().copied()).unwrap_or('ー') } else { m };
                nc.push(out_c); rg.push((i, end)); i = end; continue;
            }
            'ー' => {
                nc.push(prolonged_vowel_for(nc.last().copied()).unwrap_or('ー'));
                rg.push((i, i + 1));
            }
            _ => { nc.push(c.to_lowercase().next().unwrap_or(c)); rg.push((i, i + 1)); }
        }
        i += 1;
    }
    thread_local! {
        static HIGHLIGHT_MATCHER: std::cell::RefCell<Matcher> = std::cell::RefCell::new(Matcher::new(NucleoConfig::DEFAULT));
    }
    HIGHLIGHT_MATCHER.with(|cell| {
        let mut matcher_borrow = cell.borrow_mut();
        let matcher = &mut *matcher_borrow;
    let hs: String = nc.iter().collect();
    let (mut hb, mut nb, mut idxs, mut qb) = (Vec::new(), Vec::new(), Vec::new(), String::new());
    let hay = Utf32Str::new(&hs, &mut hb);
    let nq = normalize_for_search(qt, &mut qb).to_lowercase();
    for tok in nq.split_whitespace() {
        if tok.is_empty() { continue; }
        nb.clear(); idxs.clear();
        let mut try_str = |pat: &str| -> bool {
            nb.clear();
            idxs.clear();
            matcher.fuzzy_indices(hay, Utf32Str::new(pat, &mut nb), &mut idxs).is_some()
        };
        let hit = try_str(tok)
            || romaji_to_hiragana_exact_n(tok).map(|s| normalize_prolonged_vowels(&s)).as_deref().is_some_and(&mut try_str)
            || romaji_to_hiragana(tok).map(|s| normalize_prolonged_vowels(&s)).as_deref().is_some_and(&mut try_str);
        if hit { for &ni in &idxs { if let Some(&(s, e)) = rg.get(ni as usize) { for m in &mut mask[s..e] { *m = true; } } } }
    }
    mask
    })
}

fn is_app_excluded(app: &AppEntry, excluded: &[String]) -> bool {
    !excluded.is_empty() && (matches_exclusion_rule(&app.name, app.exec_path.as_deref(), excluded)
        || (app.shortcut_path.is_some() && matches_exclusion_rule(&app.name, app.shortcut_path.as_deref(), excluded)))
}

fn extract_exec_stem(name: &str) -> Option<&str> {
    let dot = name.rfind('.')?;
    (dot > 0).then(|| name[..dot].trim()).filter(|s| !s.is_empty())
}

fn app_matches_target(app: &AppEntry, target: &str, buf: &mut String) -> bool {
    if eq_or_starts_with_ignore_case(&app.id, target).0 { return true; }
    if eq_or_starts_with_ignore_case(normalize_for_search(&app.name, buf), target).0 { return true; }
    if app.alt_names.iter().any(|a| eq_or_starts_with_ignore_case(normalize_for_search(a, buf), target).0) { return true; }
    if let Some(en) = app.exec_path.as_deref().and_then(extract_exec_file_name) {
        if eq_or_starts_with_ignore_case(en, target).0 { return true; }
        if let Some(st) = extract_exec_stem(en) {
            if eq_or_starts_with_ignore_case(st, target).0 { return true; }
        }
    }
    false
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
                if mapped == 'ー' {
                    buf.push(prolonged_vowel_for(buf.chars().next_back()).unwrap_or('ー'));
                } else {
                    buf.push(mapped);
                }
            }
            'ー' => {
                buf.push(prolonged_vowel_for(buf.chars().next_back()).unwrap_or('ー'));
            }
            _ => buf.push(c),
        }
    }

    buf.trim()
}


fn prolonged_vowel_for(prev: Option<char>) -> Option<char> {
    let c = prev?;
    if "あかさたなはまやらわアカサタナハマヤラワがざだばぱガザダバパぁゃゎァャヮ".contains(c) {
        Some('あ')
    } else if "いきしちにひみりイキシチニヒミリぎじぢびぴギジヂビピぃィ".contains(c) {
        Some('い')
    } else if "うくすつぬふむゆるウクスツヌフムユルぐずづぶぷゔグズヅブプヴぅゅゥュ".contains(c) {
        Some('う')
    } else if "えけせてねへめれエケセテネヘメレげぜでべぺゲゼデベペぇェ".contains(c) {
        Some('え')
    } else if "おこそとのほもよろをオコソトノホモヨロヲごぞどぼぽゴゾドボポぉょォョ".contains(c) {
        Some('お')
    } else {
        None
    }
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

    if app.exec_path.is_some() {
        actions.push(Action { id: ACTION_LAUNCH_ELEVATED.to_string(), label: "管理者として実行".to_string() });
        actions.push(Action { id: ACTION_OPEN_DIR.to_string(), label: "インストール先を開く".to_string() });
        actions.push(Action { id: ACTION_COPY_PATH.to_string(), label: "パスをコピー".to_string() });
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
            shortcut_path: None,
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
            shortcut_path: None,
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
        assert_eq!(results[0].actions.len(), 4);
        assert_eq!(results[0].actions[3].id, ACTION_COPY_PATH);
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
                last_used_at: NOW - 60, ewma_milli: 0 },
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
                last_used_at: NOW - 10, ewma_milli: 0 },
        );
        usage.insert(
            "m".to_string(),
            UsageRecord {
                item_id: "m".to_string(),
                launch_count: 1,
                last_used_at: NOW - 10, ewma_milli: 0 },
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
                        last_used_at: NOW - (i as i64 * 1_000), ewma_milli: 0 },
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

    #[test]
    fn ux_enhancements_romaji_tokens_options_and_highlights() {
        let mut engine = SearchEngine::new();
        let apps = vec![
            make_store_app("calc", "電卓", &[], "Microsoft.WindowsCalculator!App"),
            make_win32_app("notepad", "メモ帳", &[], r"C:\Windows\notepad.exe", None),
            make_store_app("term", "ターミナル", &[], "Microsoft.WindowsTerminal!App"),
            make_win32_app("vscode", "Visual Studio Code", &[], r"C:\VSCode\Code.exe", None),
            make_win32_app("unins", "App Uninstaller", &[], r"C:\App\unins000.exe", None),
        ];
        assert_eq!(engine.search_apps("dentaku", &apps, &HashMap::new(), &ctx(5), Path::new("/i"))[0].id, "calc");
        assert_eq!(engine.search_apps("memochou", &apps, &HashMap::new(), &ctx(5), Path::new("/i"))[0].id, "notepad");
        assert_eq!(engine.search_apps("ta-minaru", &apps, &HashMap::new(), &ctx(5), Path::new("/i"))[0].id, "term");
        assert_eq!(engine.search_apps("code visual", &apps, &HashMap::new(), &ctx(5), Path::new("/i"))[0].id, "vscode");
        assert_eq!(engine.search_apps("code", &apps, &HashMap::new(), &ctx(5), Path::new("/i"))[0].id, "vscode");

        let aliases = BTreeMap::from([("ed".to_string(), "メモ帳".to_string())]);
        let mut qa = BTreeMap::new();
        qa.insert("c".to_string(), vec![QueryAffinityRecord { norm_query: "c".to_string(), item_id: "vscode".to_string(), select_count: 5, last_used_at: NOW, ewma_milli: 0 }]);
        let pinned = vec!["ターミナル".to_string()];
        let excluded = vec!["uninstall".to_string()];
        let opts = SearchOptions { query_affinity: Some(&qa), aliases: Some(&aliases), pinned_apps: &pinned, excluded_apps: &excluded };

        let empty_res = engine.search_apps_with_options("", &apps, &HashMap::new(), opts, &ctx(10), Path::new("/i"));
        assert_eq!(empty_res.len(), 4);
        assert_eq!(empty_res[0].id, "term");
        assert_eq!(engine.search_apps_with_options("ed", &apps, &HashMap::new(), opts, &ctx(5), Path::new("/i"))[0].id, "notepad");
        assert_eq!(engine.search_apps_with_options("c", &apps, &HashMap::new(), opts, &ctx(5), Path::new("/i"))[0].id, "vscode");

        let mask = compute_highlight_char_mask("Visual Studio Code", "vsc");
        assert_eq!(mask.len(), "Visual Studio Code".chars().count());
        assert!(mask[0] && mask[7] && mask[14]);
        let rmask = compute_highlight_char_mask("ターミナル", "ta-minaru");
        assert_eq!(rmask, vec![true, true, true, true, true]);
    }
}

/// かな直後の長音符（`ー`）を 1 文字対 1 文字で対応する母音（あ・い・う・え・お）へ正規化する。
/// 文字数が変化しないため、ハイライト用の文字インデックス対応が完全に維持される。
pub fn normalize_prolonged_vowels(input: &str) -> String {
    if !input.contains('ー') {
        return input.to_string();
    }
    let mut out = String::with_capacity(input.len());
    let mut prev_vowel: Option<char> = None;
    for ch in input.chars() {
        if ch == 'ー' {
            if let Some(v) = prev_vowel {
                out.push(v);
                // Keep prev_vowel so chained prolonged marks still map cleanly
                continue;
            }
        }
        prev_vowel = kana_trailing_vowel(ch);
        out.push(ch);
    }
    out
}

fn kana_trailing_vowel(ch: char) -> Option<char> {
    match ch {
        'あ' | 'ぁ' | 'か' | 'が' | 'さ' | 'ざ' | 'た' | 'だ' | 'な' | 'は' | 'ば' | 'ぱ'
        | 'ま' | 'や' | 'ゃ' | 'ら' | 'わ' | 'ゎ' => Some('あ'),
        'い' | 'ぃ' | 'き' | 'ぎ' | 'し' | 'じ' | 'ち' | 'ぢ' | 'に' | 'ひ' | 'び' | 'ぴ'
        | 'み' | 'り' | 'ゐ' => Some('い'),
        'う' | 'ぅ' | 'ゔ' | 'く' | 'ぐ' | 'す' | 'ず' | 'つ' | 'づ' | 'ぬ' | 'ふ' | 'ぶ'
        | 'ぷ' | 'む' | 'ゆ' | 'ゅ' | 'る' => Some('う'),
        'え' | 'ぇ' | 'け' | 'げ' | 'せ' | 'ぜ' | 'て' | 'で' | 'ね' | 'へ' | 'べ' | 'ぺ'
        | 'め' | 'れ' | 'ゑ' => Some('え'),
        'お' | 'ぉ' | 'こ' | 'ご' | 'そ' | 'ぞ' | 'と' | 'ど' | 'の' | 'ほ' | 'ぼ' | 'ぽ'
        | 'も' | 'よ' | 'ょ' | 'ろ' | 'を' => Some('お'),
        _ => None,
    }
}

#[cfg(test)]
mod v04_search_tests {
    use super::*;

    #[test]
    fn prolonged_vowel_normalization_preserves_char_count() {
        assert_eq!(normalize_prolonged_vowels("めーる"), "めえる");
        assert_eq!(normalize_prolonged_vowels("たーみなる"), "たあみなる");
        assert_eq!(normalize_prolonged_vowels("こーど"), "こおど");
        assert_eq!(
            "たーみなる".chars().count(),
            normalize_prolonged_vowels("たーみなる").chars().count()
        );
    }
}
