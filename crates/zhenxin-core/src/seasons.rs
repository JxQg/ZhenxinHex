//! 赛季时间均为 UTC 毫秒。编号 0 仅供预赛季复盘，空计划表示未启用赛季。
use crate::MatchIngestPayload;
use serde::{Deserialize, Serialize};

pub const SEASON_PROTOCOL: u32 = 1;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Season {
    pub id: i64,
    pub start_ms: i64,
    pub end_ms: Option<i64>,
    /// 仅等待 S1 的预赛季使用。到达起点后移入 S1 的 end_ms。
    pub scheduled_end_ms: Option<i64>,
    pub min_duration_secs: i32,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeasonSummary {
    pub season: Season,
    pub total_matches: usize,
    pub rated_matches: usize,
    pub players: usize,
    pub ranked: usize,
    pub updated_at: i64,
    pub reason: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SeasonProjection {
    pub display_name: String,
    pub final_score: i32,
    pub opening_score: i32,
    pub games: usize,
    pub rank: Option<usize>,
}

impl MatchIngestPayload {
    pub fn estimated_end_ms(&self) -> i64 {
        self.game_creation_ms
            .saturating_add(i64::from(self.game_duration) * 1000)
    }
}

/// 计划按开始时间递增，已到期的分界在读取战报前由服务端补齐。
pub fn season_for(seasons: &[Season], ended_ms: i64) -> i64 {
    let index = seasons.partition_point(|s| s.start_ms <= ended_ms);
    seasons[..index].last().map_or(0, |s| s.id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cutoff_is_exclusive_and_upload_time_is_irrelevant() {
        let schedule = [0, 1, 2].map(|id| Season {
            id,
            start_ms: id * 1_000_000,
            ..Default::default()
        });
        let g = MatchIngestPayload {
            game_creation_ms: 1_400_000,
            game_duration: 600,
            ..Default::default()
        };
        assert_eq!(season_for(&schedule, 999_999), 0);
        assert_eq!(season_for(&schedule, g.estimated_end_ms() - 1), 1);
        assert_eq!(season_for(&schedule, g.estimated_end_ms()), 2);
    }
}
