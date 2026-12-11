//! Frecency（頻度 × 新しさ）および Query-Item Affinity スコア計算モジュール。

/// 指数減衰の半減期: 72 時間（秒）。
const HALF_LIFE_SECS: f64 = 72.0 * 3600.0;
/// 直近の短期リセンシーブースト対象ウィンドウ: 1 時間（秒）。
const RECENT_BOOST_WINDOW_SECS: f64 = 3600.0;

/// クエリ検索時に加算される Frecency ボーナスの上限（`EXACT_MATCH_BONUS = 120` 未満）。
pub const MAX_FRECENCY_QUERY_BONUS: u32 = 100;
/// 空クエリ時ソート用スコアの上限（`pinned_apps` 用のヘッドルームを確保）。
pub const MAX_FRECENCY_EMPTY_SCORE: u32 = u32::MAX / 2;
/// クエリ親和性ボーナスの上限（完全一致）。
pub const MAX_EXACT_AFFINITY_BONUS: u32 = 260;
/// クエリ親和性ボーナスの上限（前方一致）。
pub const MAX_PREFIX_AFFINITY_BONUS: u32 = 110;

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

/// 起動回数と最終利用時刻から連続 Frecency スコアを算出する。
pub fn frecency_score(launch_count: u64, last_used_at: i64, now_unix: i64) -> f64 {
    if launch_count == 0 {
        return 0.0;
    }
    (launch_count as f64) * decay_weight(last_used_at, now_unix)
}

/// ファジーマッチスコアに加算する対数キャップ付き Frecency ボーナスを算出する。
pub fn frecency_bonus(launch_count: u64, last_used_at: i64, now_unix: i64) -> u32 {
    let score = frecency_score(launch_count, last_used_at, now_unix);
    if !score.is_finite() || score <= 0.0 {
        return 0;
    }
    let scaled = (22.0 * (1.0 + score).ln()).round();
    if !scaled.is_finite() || scaled <= 0.0 {
        return 0;
    }
    if scaled >= MAX_FRECENCY_QUERY_BONUS as f64 {
        MAX_FRECENCY_QUERY_BONUS
    } else {
        scaled as u32
    }
}

/// 空クエリ時ソート用の広レンジ Frecency スコア（上限 `u32::MAX / 2`）を算出する。
pub fn frecency_empty_score(launch_count: u64, last_used_at: i64, now_unix: i64) -> u32 {
    if launch_count == 0 {
        return 0;
    }
    let score = frecency_score(launch_count, last_used_at, now_unix);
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

/// クエリ・アイテム親和性（選択履歴）ボーナスを算出する（完全一致: 最大260、前方一致: 最大110）。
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
    if !effective.is_finite() || effective <= 0.0 {
        return 0;
    }
    let (factor, cap) = if is_exact_query {
        (75.0, MAX_EXACT_AFFINITY_BONUS)
    } else {
        (32.0, MAX_PREFIX_AFFINITY_BONUS)
    };
    let scaled = (factor * (1.0 + effective).ln()).round();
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

        // 時計ずれ（未来時刻）やオーバーフロー境界
        assert!((decay_weight(NOW + 9999, NOW) - 2.0).abs() < 1e-9);
        assert!((decay_weight(i64::MAX, i64::MIN) - 2.0).abs() < 1e-9);
        assert!(decay_weight(i64::MIN, i64::MAX) >= 0.0);
    }

    #[test]
    fn frecency_bonus_log_cap_and_empty_score() {
        assert_eq!(frecency_bonus(0, NOW, NOW), 0);
        // 1 回起動直後: score=2.0 -> round(22 * ln(3)) = 24
        assert_eq!(frecency_bonus(1, NOW, NOW), 24);
        assert!(frecency_bonus(10, NOW, NOW) > frecency_bonus(1, NOW, NOW));
        // 大量起動でも MAX_FRECENCY_QUERY_BONUS (100) を絶対に超えない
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

        // 減衰により直近の選択が古い選択より優先される
        let recent = query_affinity_bonus(2, NOW - 60, NOW, true);
        let old = query_affinity_bonus(2, NOW - SECS_30D, NOW, true);
        assert!(recent > old);
    }
}
