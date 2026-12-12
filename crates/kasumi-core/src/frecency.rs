//! Frecency（頻度 × 新しさ・EWMA 減衰）および Query-Item Affinity スコア計算モジュール。

use crate::model::{QueryAffinityRecord, UsageRecord};

/// 指数減衰の半減期: 72 時間（秒）。
const HALF_LIFE_SECS: f64 = 72.0 * 3600.0;
/// 直近の短期リセンシーブースト対象ウィンドウ: 1 時間（秒）。
const RECENT_BOOST_WINDOW_SECS: f64 = 3600.0;

/// 固定小数点 EWMA スコアの倍率（`1000 == 1.0`）。
pub const EWMA_SCALE: f64 = 1000.0;
/// クエリ検索時に加算される Frecency ボーナスの上限（`EXACT_MATCH_BONUS = 120` 未満）。
pub const MAX_FRECENCY_QUERY_BONUS: u32 = 100;
/// 空クエリ時ソート用スコアの上限（`pinned_apps` 用のヘッドルームを確保）。
pub const MAX_FRECENCY_EMPTY_SCORE: u32 = u32::MAX / 2;
/// クエリ親和性ボーナスの上限（完全一致）。
pub const MAX_EXACT_AFFINITY_BONUS: u32 = 260;
/// クエリ親和性ボーナスの上限（前方一致）。
pub const MAX_PREFIX_AFFINITY_BONUS: u32 = 110;

/// 純粋な72時間半減期の指数減衰係数（0.0..=1.0）を返す。
pub fn base_exponential_decay(last_used_at: i64, now_unix: i64) -> f64 {
    let elapsed: f64 = if last_used_at >= now_unix {
        0.0
    } else {
        ((now_unix as i128) - (last_used_at as i128)) as f64
    };
    (-std::f64::consts::LN_2 * (elapsed / HALF_LIFE_SECS)).exp()
}

/// 72時間半減期の連続指数減衰と直近1時間以内の短期ブースト（最大 +1.0）から減衰係数を返す。
pub fn decay_weight(last_used_at: i64, now_unix: i64) -> f64 {
    let elapsed: f64 = if last_used_at >= now_unix {
        0.0
    } else {
        ((now_unix as i128) - (last_used_at as i128)) as f64
    };

    let base_decay = (-std::f64::consts::LN_2 * (elapsed / HALF_LIFE_SECS)).exp();
    let recent_boost = if elapsed < RECENT_BOOST_WINDOW_SECS {
        1.0 - (elapsed / RECENT_BOOST_WINDOW_SECS)
    } else {
        0.0
    };
    base_decay + recent_boost
}

/// 起動・選択イベント発生時に、前回スコアを時間減衰させた上で `+1.0` 加算した新しい固定小数点 EWMA 値を返す。
pub fn next_ewma_milli(
    prev_ewma_milli: u64,
    prev_count: u64,
    prev_last_used_at: i64,
    now_unix: i64,
) -> u64 {
    if prev_count == 0 && prev_ewma_milli == 0 {
        return EWMA_SCALE as u64;
    }
    let prev = if prev_ewma_milli > 0 {
        (prev_ewma_milli as f64) / EWMA_SCALE
    } else {
        prev_count as f64
    };
    let decayed = prev * base_exponential_decay(prev_last_used_at, now_unix) + 1.0;
    if !decayed.is_finite() || decayed <= 0.0 {
        EWMA_SCALE as u64
    } else {
        (decayed * EWMA_SCALE)
            .round()
            .clamp(1.0, (u64::MAX / 2) as f64) as u64
    }
}

fn effective_magnitude(ewma_milli: u64, count: u64) -> f64 {
    if ewma_milli > 0 {
        (ewma_milli as f64) / EWMA_SCALE
    } else {
        count as f64
    }
}

/// 起動回数と最終利用時刻から連続 Frecency スコアを算出する。
pub fn frecency_score(launch_count: u64, last_used_at: i64, now_unix: i64) -> f64 {
    if launch_count == 0 {
        return 0.0;
    }
    (launch_count as f64) * decay_weight(last_used_at, now_unix)
}

/// `UsageRecord`（EWMA 対応）から連続 Frecency スコアを算出する。
pub fn frecency_score_record(rec: &UsageRecord, now_unix: i64) -> f64 {
    if rec.launch_count == 0 && rec.ewma_milli == 0 {
        return 0.0;
    }
    effective_magnitude(rec.ewma_milli, rec.launch_count) * decay_weight(rec.last_used_at, now_unix)
}

fn scale_query_bonus(score: f64) -> u32 {
    if !score.is_finite() || score <= 0.0 {
        return 0;
    }
    let scaled = (22.0 * (1.0 + score).ln()).round();
    if !scaled.is_finite() || scaled <= 0.0 {
        0
    } else if scaled >= MAX_FRECENCY_QUERY_BONUS as f64 {
        MAX_FRECENCY_QUERY_BONUS
    } else {
        scaled as u32
    }
}

/// ファジーマッチスコアに加算する対数キャップ付き Frecency ボーナスを算出する。
pub fn frecency_bonus(launch_count: u64, last_used_at: i64, now_unix: i64) -> u32 {
    scale_query_bonus(frecency_score(launch_count, last_used_at, now_unix))
}

/// `UsageRecord`（EWMA 対応）からファジーマッチ加算用 Frecency ボーナスを算出する。
pub fn frecency_bonus_record(rec: &UsageRecord, now_unix: i64) -> u32 {
    scale_query_bonus(frecency_score_record(rec, now_unix))
}

fn scale_empty_score(score: f64) -> u32 {
    if !score.is_finite() || score <= 0.0 {
        return 1;
    }
    let scaled = (score * 10_000.0).round();
    if !scaled.is_finite() || scaled >= MAX_FRECENCY_EMPTY_SCORE as f64 {
        MAX_FRECENCY_EMPTY_SCORE
    } else {
        (scaled as u32).max(1)
    }
}

/// 空クエリ時ソート用の広レンジ Frecency スコア（上限 `u32::MAX / 2`）を算出する。
pub fn frecency_empty_score(launch_count: u64, last_used_at: i64, now_unix: i64) -> u32 {
    if launch_count == 0 {
        return 0;
    }
    scale_empty_score(frecency_score(launch_count, last_used_at, now_unix))
}

/// `UsageRecord`（EWMA 対応）から空クエリ時ソート用スコアを算出する。
pub fn frecency_empty_score_record(rec: &UsageRecord, now_unix: i64) -> u32 {
    if rec.launch_count == 0 && rec.ewma_milli == 0 {
        return 0;
    }
    scale_empty_score(frecency_score_record(rec, now_unix))
}

/// クエリ・アイテム親和性（選択履歴）ボーナスを算出する。
pub fn query_affinity_bonus(
    select_count: u64,
    last_used_at: i64,
    now_unix: i64,
    is_exact_query: bool,
) -> u32 {
    if select_count == 0 {
        return 0;
    }
    let effective = (select_count as f64) * decay_weight(last_used_at, now_unix);
    scale_affinity_bonus(effective, is_exact_query, 1.0)
}

/// `QueryAffinityRecord`（EWMA＋前方一致クエリ長比率減衰対応）から親和性ボーナスを算出する。
pub fn query_affinity_bonus_record(
    rec: &QueryAffinityRecord,
    now_unix: i64,
    query_char_len: usize,
    stored_char_len: usize,
) -> u32 {
    if (rec.select_count == 0 && rec.ewma_milli == 0) || query_char_len == 0 {
        return 0;
    }
    let is_exact = query_char_len >= stored_char_len;
    let effective =
        effective_magnitude(rec.ewma_milli, rec.select_count) * decay_weight(rec.last_used_at, now_unix);
    let len_factor = if is_exact {
        1.0
    } else {
        let ratio = (query_char_len as f64) / (stored_char_len.max(1) as f64);
        if query_char_len <= 1 {
            ratio
        } else {
            ratio.sqrt()
        }
    };
    scale_affinity_bonus(effective, is_exact, len_factor)
}

fn scale_affinity_bonus(effective: f64, is_exact_query: bool, len_factor: f64) -> u32 {
    if !effective.is_finite() || effective <= 0.0 {
        return 0;
    }
    let (factor, cap) = if is_exact_query {
        (75.0, MAX_EXACT_AFFINITY_BONUS)
    } else {
        (32.0, MAX_PREFIX_AFFINITY_BONUS)
    };
    let raw = (factor * (1.0 + effective).ln()).min(cap as f64) * len_factor;
    let scaled = raw.round();
    if !scaled.is_finite() || scaled <= 0.0 {
        0
    } else if scaled >= cap as f64 {
        cap
    } else {
        scaled as u32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_700_000_000;
    const SECS_1H: i64 = 3_600;
    const SECS_72H: i64 = 72 * 3_600;
    const SECS_30D: i64 = 30 * 86_400;

    #[test]
    fn continuous_decay_and_recent_boost() {
        let w_now = decay_weight(NOW, NOW);
        let w_30m = decay_weight(NOW - 1_800, NOW);
        let w_1h = decay_weight(NOW - SECS_1H, NOW);
        let w_72h = decay_weight(NOW - SECS_72H, NOW);
        let w_144h = decay_weight(NOW - 2 * SECS_72H, NOW);

        assert!((w_now - 2.0).abs() < 1e-9);
        assert!(w_now > w_30m && w_30m > w_1h);
        assert!((w_72h - 0.5).abs() < 1e-6);
        assert!((w_144h - 0.25).abs() < 1e-6);

        assert!((decay_weight(NOW + 9999, NOW) - 2.0).abs() < 1e-9);
        assert!((decay_weight(i64::MAX, i64::MIN) - 2.0).abs() < 1e-9);
        assert!(decay_weight(i64::MIN, i64::MAX) >= 0.0);
    }

    #[test]
    fn ewma_prevents_zombie_resurrection_after_long_idle() {
        let old_milli = 1_000_000;
        let revived_milli = next_ewma_milli(old_milli, 1000, NOW - 3 * SECS_30D, NOW);
        assert!(revived_milli <= 1005, "revived_milli={revived_milli}");

        let revived_rec = UsageRecord {
            item_id: "old".into(),
            launch_count: 1001,
            last_used_at: NOW,
            ewma_milli: revived_milli,
        };
        let active_rec = UsageRecord {
            item_id: "daily".into(),
            launch_count: 15,
            last_used_at: NOW - 300,
            ewma_milli: 12_000,
        };
        assert!(frecency_bonus_record(&active_rec, NOW) > frecency_bonus_record(&revived_rec, NOW));
    }

    #[test]
    fn prefix_affinity_attenuates_short_single_char_queries() {
        let rec = QueryAffinityRecord {
            norm_query: "powershell".into(),
            item_id: "pwsh".into(),
            select_count: 20,
            last_used_at: NOW,
            ewma_milli: 20_000,
        };
        let b_1char = query_affinity_bonus_record(&rec, NOW, 1, 10);
        let b_4char = query_affinity_bonus_record(&rec, NOW, 4, 10);
        let b_exact = query_affinity_bonus_record(&rec, NOW, 10, 10);
        assert!(b_1char <= 15);
        assert!(b_4char > b_1char && b_exact > b_4char);
    }

    #[test]
    fn frecency_bonus_log_cap_and_empty_score() {
        assert_eq!(frecency_bonus(0, NOW, NOW), 0);
        assert_eq!(frecency_bonus(1, NOW, NOW), 24);
        assert!(frecency_bonus(10, NOW, NOW) > frecency_bonus(1, NOW, NOW));
        assert_eq!(frecency_bonus(500, NOW, NOW), MAX_FRECENCY_QUERY_BONUS);
        assert_eq!(frecency_bonus(u64::MAX, NOW, NOW), MAX_FRECENCY_QUERY_BONUS);

        assert_eq!(frecency_empty_score(0, NOW, NOW), 0);
        assert!(frecency_empty_score(200, NOW, NOW) > frecency_empty_score(60, NOW, NOW));
        assert_eq!(frecency_empty_score(u64::MAX, NOW, NOW), u32::MAX / 2);
        assert_eq!(frecency_empty_score(1, i64::MIN, i64::MAX), 1);
    }

    #[test]
    fn query_affinity_bonus_exact_and_prefix_caps() {
        assert_eq!(query_affinity_bonus(0, NOW, NOW, true), 0);
        assert_eq!(query_affinity_bonus(0, NOW, NOW, false), 0);

        let exact_1 = query_affinity_bonus(1, NOW, NOW, true);
        let prefix_1 = query_affinity_bonus(1, NOW, NOW, false);
        assert!(exact_1 > prefix_1 && prefix_1 > 0);

        assert_eq!(query_affinity_bonus(1_000, NOW, NOW, true), 260);
        assert_eq!(query_affinity_bonus(1_000, NOW, NOW, false), 110);
        assert_eq!(query_affinity_bonus(u64::MAX, NOW, NOW, true), 260);
        assert_eq!(query_affinity_bonus(u64::MAX, NOW, NOW, false), 110);

        let recent = query_affinity_bonus(2, NOW - 60, NOW, true);
        let old = query_affinity_bonus(2, NOW - SECS_30D, NOW, true);
        assert!(recent > old);
    }
}
