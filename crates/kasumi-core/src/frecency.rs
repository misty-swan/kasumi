//! Frecency（頻度 × 新しさ）スコア計算モジュール。

/// 24 時間（秒）
const SECS_24H: i64 = 86_400;
/// 7 日間（秒）
const SECS_7D: i64 = 604_800;
/// 30 日間（秒）
const SECS_30D: i64 = 2_592_000;

/// 経過時間に応じた減衰係数を返す。
///
/// - 直近 24 時間以内 (`<= 86_400` 秒): `4.0`
/// - 7 日以内 (`<= 604_800` 秒): `2.0`
/// - 30 日以内 (`<= 2_592_000` 秒): `1.0`
/// - それ以前: `0.5`
///
/// `last_used_at > now_unix`（時計のずれ等）の場合は経過時間 0 とみなし `4.0` を返す。
pub fn decay_weight(last_used_at: i64, now_unix: i64) -> f64 {
    let elapsed = now_unix.saturating_sub(last_used_at).max(0);
    if elapsed <= SECS_24H {
        4.0
    } else if elapsed <= SECS_7D {
        2.0
    } else if elapsed <= SECS_30D {
        1.0
    } else {
        0.5
    }
}

/// 起動回数と最終利用時刻から Frecency スコアを算出する。
pub fn frecency_score(launch_count: u64, last_used_at: i64, now_unix: i64) -> f64 {
    if launch_count == 0 {
        return 0.0;
    }
    launch_count as f64 * decay_weight(last_used_at, now_unix)
}

/// ファジーマッチスコアに加算する Frecency ボーナスを算出する。
///
/// `frecency_score` にスケーリング係数 `10.0` を掛け、`u32::MAX` でクランプして返す。
pub fn frecency_bonus(launch_count: u64, last_used_at: i64, now_unix: i64) -> u32 {
    let score = frecency_score(launch_count, last_used_at, now_unix);
    if score <= 0.0 || !score.is_finite() {
        return 0;
    }
    (score * 10.0).min(u32::MAX as f64) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_700_000_000;

    #[test]
    fn decay_weight_boundaries() {
        // 直近 24 時間以内
        assert_eq!(decay_weight(NOW, NOW), 4.0);
        assert_eq!(decay_weight(NOW - 1, NOW), 4.0);
        assert_eq!(decay_weight(NOW - SECS_24H, NOW), 4.0);

        // 24 時間超 〜 7 日以内
        assert_eq!(decay_weight(NOW - SECS_24H - 1, NOW), 2.0);
        assert_eq!(decay_weight(NOW - SECS_7D, NOW), 2.0);

        // 7 日超 〜 30 日以内
        assert_eq!(decay_weight(NOW - SECS_7D - 1, NOW), 1.0);
        assert_eq!(decay_weight(NOW - SECS_30D, NOW), 1.0);

        // 30 日超
        assert_eq!(decay_weight(NOW - SECS_30D - 1, NOW), 0.5);
        assert_eq!(decay_weight(0, NOW), 0.5);
    }

    #[test]
    fn decay_weight_handles_future_timestamp_and_overflow() {
        assert_eq!(decay_weight(NOW + 3600, NOW), 4.0);
        assert_eq!(decay_weight(i64::MAX, NOW), 4.0);
        assert_eq!(decay_weight(i64::MIN, i64::MAX), 0.5);
    }

    #[test]
    fn frecency_score_calculation() {
        assert_eq!(frecency_score(0, NOW, NOW), 0.0);
        assert_eq!(frecency_score(5, NOW - 100, NOW), 20.0);
        assert_eq!(frecency_score(5, NOW - SECS_7D, NOW), 10.0);
        assert_eq!(frecency_score(5, NOW - SECS_30D, NOW), 5.0);
        assert_eq!(frecency_score(5, NOW - SECS_30D - 10, NOW), 2.5);
    }

    #[test]
    fn frecency_score_prefers_recent_over_stale() {
        // 直近 24h に 2 回 (8.0) > 30 日以上前に 10 回 (5.0)
        let recent = frecency_score(2, NOW - 60, NOW);
        let stale = frecency_score(10, NOW - SECS_30D - 100, NOW);
        assert!(recent > stale);
    }

    #[test]
    fn frecency_bonus_scaling_and_clamping() {
        assert_eq!(frecency_bonus(0, NOW, NOW), 0);
        assert_eq!(frecency_bonus(1, NOW - 10, NOW), 40);
        assert_eq!(frecency_bonus(3, NOW - SECS_7D, NOW), 60);
        assert_eq!(frecency_bonus(1, NOW - SECS_30D - 1, NOW), 5);
        // 極端に大きい launch_count でも u32::MAX にクランプされる
        assert_eq!(frecency_bonus(u64::MAX, NOW, NOW), u32::MAX);
    }
}
