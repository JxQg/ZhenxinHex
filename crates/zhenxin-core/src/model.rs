use crate::{
    CaptureInfo, Contribution, MatchDecision, MatchHonor, MatchTimeline, RatingAlgorithm,
    RatingStatus, SkillEvent,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuthRole {
    Member,
    Admin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ConfidenceLevel {
    #[default]
    Provisional,
    Settling,
    Established,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TeamSide {
    Blue,
    Red,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ScoringConfig {
    // V2 按原字节序列匹配存量 config_json，避免重放时生成重复规则。
    #[serde(skip_serializing_if = "RatingAlgorithm::is_v2")]
    pub algorithm: RatingAlgorithm,
    pub min_roster_matches: usize,
    pub min_duration_secs: i32,
    pub perf_weight: f64,
    pub display_base: i32,
    pub display_scale: f64,
    pub tau: f64,
    pub outcome_min: f64,
    pub outcome_max: f64,
    pub sigma_min: f64,
    pub max_delta_mu: f64,
    pub personal_scale: f64,
}

impl Default for ScoringConfig {
    fn default() -> Self {
        Self {
            algorithm: RatingAlgorithm::V2,
            min_roster_matches: 6,
            min_duration_secs: 420,
            perf_weight: 0.15,
            display_base: 1500,
            display_scale: 40.0,
            tau: 0.083,
            outcome_min: 0.30,
            outcome_max: 0.50,
            sigma_min: 2.0,
            max_delta_mu: 1.5,
            personal_scale: 0.15,
        }
    }
}

impl ScoringConfig {
    pub fn v3() -> Self {
        Self {
            algorithm: RatingAlgorithm::V3,
            ..Self::default()
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.min_roster_matches != 6 || !(420..=86400).contains(&self.min_duration_secs) {
            return Err("要求两边各至少 3 人直接命中，最短时长须为 420 至 86400 秒".into());
        }
        if self.algorithm == RatingAlgorithm::V3 {
            let canonical = Self {
                min_duration_secs: self.min_duration_secs,
                ..Self::v3()
            };
            return if self == &canonical {
                Ok(())
            } else {
                Err("V3 第五版仅可修改最短时长，个人调幅固定为 ±30%".into())
            };
        }
        if !(0.30..=0.50).contains(&self.outcome_min)
            || !(self.outcome_min..=0.50).contains(&self.outcome_max)
            || !(0.1..=25.0 / 3.0).contains(&self.sigma_min)
            || !(0.01..=10.0).contains(&self.max_delta_mu)
            || !(0.001..=10.0).contains(&self.personal_scale)
        {
            return Err("胜负权重应在 30%～50% 之间，且下限不能超过上限；请核对能力参数".into());
        }
        if !(0.0..=0.3).contains(&self.perf_weight) {
            return Err("表现权重须为 0 到 0.30".into());
        }
        if !(0.01..=1000.0).contains(&self.display_scale)
            || !(-1_000_000..=1_000_000).contains(&self.display_base)
            || !(0.0..=10.0).contains(&self.tau)
        {
            return Err("显示基准、比例或漂移参数超出允许范围".into());
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlayerAccount {
    pub puuid: String,
    pub platform_id: String,
    pub game_name: String,
    pub tag_line: String,
    pub is_primary: bool,
    pub updated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct PlayerRating {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season_start_score: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_final_score: Option<i32>,
    /// 上季参赛但未定级时仍有最终分，只有实际继承才提供来源赛季。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub inherited_from_season: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season_net_delta: Option<i32>,
    pub mu: f64,
    pub sigma: f64,
    pub display_score: i32,
    pub confidence: ConfidenceLevel,
    pub games_count: usize,
    pub wins: usize,
    pub losses: usize,
    pub last_delta: i32,
    pub rank: Option<usize>,
    pub distinct_opponents: usize,
    pub history_confidence: f64,
    pub average_contribution: Option<f64>,
    pub mvp_count: usize,
    pub svp_count: usize,
    pub wins_with_loss: usize,
    pub losses_with_gain: usize,
    pub above_expected: usize,
    pub current_streak: usize,
    pub best_streak: usize,
    pub streak_points: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StatSampleCounts {
    pub kda: usize,
    pub participation: usize,
    pub damage: usize,
    pub taken: usize,
    pub heal: usize,
    pub cs: usize,
    pub gold: usize,
    pub conversion: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlayerStats {
    /// V1 聚合没有分项样本数。V2 中分项样本数为 0 表示未知，而非表现为零。
    #[serde(default)]
    pub sample_counts: Option<StatSampleCounts>,
    pub games_count: usize,
    pub wins: usize,
    pub losses: usize,
    pub kills: i64,
    pub deaths: i64,
    pub assists: i64,
    pub avg_kills: f64,
    pub avg_deaths: f64,
    pub avg_assists: f64,
    pub kda: f64,
    pub win_rate: f64,
    pub avg_kill_participation: f64,
    pub avg_damage_share: f64,
    #[serde(default)]
    pub avg_damage_taken_share: f64,
    #[serde(default)]
    pub avg_heal_share: f64,
    pub avg_gold_share: f64,
    #[serde(default)]
    pub avg_cs_share: f64,
    #[serde(default)]
    pub damage_conversion_rate: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlayerProfile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_recalculation: Option<AutoRecalculation>,
    #[serde(default)]
    pub pending_review: bool,
    pub id: String,
    pub display_name: String,
    pub note: String,
    pub accounts: Vec<PlayerAccount>,
    pub rating: PlayerRating,
    pub stats: PlayerStats,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct IngestParticipant {
    #[serde(default)]
    pub capture: CaptureInfo,
    pub participant_id: i32,
    pub team_id: i32,
    pub puuid: String,
    #[serde(default)]
    pub platform_id: String,
    pub game_name: String,
    pub tag_line: String,
    pub champion_id: i32,
    #[serde(default)]
    pub champ_level: i32,
    pub spell1_id: i32,
    pub spell2_id: i32,
    pub win: bool,
    pub early_surrender: bool,
    pub kills: i32,
    pub deaths: i32,
    pub assists: i32,
    pub gold_earned: i32,
    pub total_damage_to_champions: i32,
    pub total_damage_taken: i32,
    #[serde(default)]
    pub total_heal: i32,
    pub damage_to_turrets: i32,
    pub total_minions_killed: i32,
    pub neutral_minions_killed: i32,
    pub items: [i32; 7],
    #[serde(default)]
    pub augments: [i32; 6],
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MatchIngestPayload {
    #[serde(default)]
    pub collector_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeline: Option<MatchTimeline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_ended_in_surrender: Option<bool>,
    pub platform_id: String,
    pub game_id: i64,
    pub game_creation_ms: i64,
    pub game_duration: i32,
    pub game_mode: String,
    pub game_type: String,
    pub queue_id: i32,
    pub map_id: i32,
    pub participants: Vec<IngestParticipant>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct KnownIdsRequest {
    #[serde(default)]
    pub collector_version: u32,
    pub platform_id: String,
    pub game_ids: Vec<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct KnownIdsResponse {
    pub known_game_ids: Vec<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct IngestRequest {
    pub matches: Vec<MatchIngestPayload>,
    pub uploaded_by: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct IngestResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_recalculation: Option<AutoRecalculation>,
    pub pending_review: usize,
    pub conflicts: usize,
    pub received: usize,
    pub inserted: usize,
    pub skipped_existing: usize,
    #[serde(default)]
    pub updated_existing: usize,
    pub valid_custom: usize,
    pub recomputed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct AutoRecalculation {
    pub task_id: String,
    pub status: String,
    pub pending_count: usize,
    pub last_success_at: Option<i64>,
    pub error: Option<String>,
    pub failures: usize,
}

impl AutoRecalculation {
    pub fn is_pending(&self) -> bool {
        matches!(self.status.as_str(), "queued" | "running" | "retrying")
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RatingStatusResponse {
    pub run_id: String,
    pub roster_revision: i64,
    pub auto_recalculation: AutoRecalculation,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RosterResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_recalculation: Option<AutoRecalculation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recalculating_puuids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seasons: Vec<crate::SeasonSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season_id: Option<i64>,
    pub run_id: String,
    pub rule_version: String,
    pub roster_revision: i64,
    pub api_version: u32,
    pub config: ScoringConfig,
    pub players: Vec<PlayerProfile>,
    #[serde(default)]
    pub pending_puuids: Vec<String>,
    /// 仅包含正式名单中有客户端自报记录的账号，不证明账号归属或安装状态。
    #[serde(default)]
    pub client_puuids: Vec<String>,
    pub total_matches: usize,
    pub valid_matches: usize,
    pub updated_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WhoAmIResponse {
    pub role: AuthRole,
    pub version: String,
    pub config: ScoringConfig,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct CreatePlayerRequest {
    pub display_name: String,
    pub note: Option<String>,
    pub puuid: String,
    pub platform_id: String,
    pub game_name: String,
    pub tag_line: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePlayerRequest {
    pub display_name: Option<String>,
    pub note: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BindAccountRequest {
    pub puuid: String,
    pub platform_id: String,
    pub game_name: String,
    pub tag_line: String,
    pub is_primary: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MatchOverrideRequest {
    pub manual_override: Option<bool>,
    pub reason: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RatingEntry {
    pub contribution_score: Option<f64>,
    pub platform_id: String,
    pub game_id: i64,
    pub game_creation_ms: i64,
    pub champion_id: i32,
    pub win: bool,
    pub kills: i32,
    pub deaths: i32,
    pub assists: i32,
    pub score_before: i32,
    pub score_after: i32,
    pub delta: i32,
    pub matched_roster_count: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct StatsSample {
    pub limit: usize,
    pub stats: PlayerStats,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlayerMatchSummary {
    #[serde(default)]
    pub recalculating: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season_id: Option<i64>,
    pub rating_status: RatingStatus,
    pub contribution_score: Option<f64>,
    #[serde(default)]
    pub badge: Option<String>,
    #[serde(default)]
    pub pending_publication: bool,
    pub platform_id: String,
    pub game_id: i64,
    pub game_creation_ms: i64,
    pub game_duration: i32,
    pub game_mode: String,
    pub queue_id: i32,
    pub map_id: i32,
    pub matched_roster_count: usize,
    pub is_valid_custom: bool,
    pub manual_override: Option<bool>,
    pub my_participant: IngestParticipant,
    #[serde(default)]
    pub honors: Vec<MatchHonor>,
    pub delta: Option<i32>,
    pub score_after: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ChampionCount {
    pub champion_id: i32,
    pub count: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlayerRecordResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season_id: Option<i64>,
    pub run_id: String,
    pub rule_version: String,
    pub roster_revision: i64,
    pub player: PlayerProfile,
    pub entries: Vec<RatingEntry>,
    pub samples: Vec<StatsSample>,
    pub matches: Vec<PlayerMatchSummary>,
    #[serde(default)]
    pub champion_counts: Vec<ChampionCount>,
    pub total_matches: usize,
    pub page: usize,
    pub page_size: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ParticipantRatingDelta {
    pub participant_id: i32,
    pub subject_id: String,
    pub contribution: Option<Contribution>,
    pub event: Option<SkillEvent>,
    pub puuid: String,
    pub player_id: Option<String>,
    pub display_name: Option<String>,
    pub is_roster_member: bool,
    pub score_before: Option<i32>,
    pub score_after: Option<i32>,
    pub delta: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct MatchDetailResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_recalculation: Option<AutoRecalculation>,
    /// 管理员核对的输入版本，防止确认尚未看到的补报冲突。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_revision: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season_id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_end_ms: Option<i64>,
    pub run_id: String,
    pub rule_version: String,
    pub roster_revision: i64,
    pub decision: MatchDecision,
    pub match_data: MatchIngestPayload,
    pub matched_roster_count: usize,
    pub is_valid_custom: bool,
    pub manual_override: Option<bool>,
    pub deltas: Vec<ParticipantRatingDelta>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LobbyMemberQuery {
    pub puuid: String,
    pub game_name: String,
    pub tag_line: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LobbyResolveRequest {
    pub members: Vec<LobbyMemberQuery>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedLobbyMember {
    pub puuid: String,
    pub player_id: Option<String>,
    pub display_name: String,
    pub account_label: String,
    pub is_roster_member: bool,
    pub score: i32,
    pub mu: f64,
    pub sigma: f64,
    pub confidence: ConfidenceLevel,
    pub games_count: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LobbyResolveResponse {
    pub run_id: String,
    pub rule_version: String,
    pub roster_revision: i64,
    pub members: Vec<ResolvedLobbyMember>,
    pub display_base: i32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct BalanceMember {
    pub id: String,
    pub name: String,
    pub score: i32,
    pub mu: f64,
    pub sigma: f64,
    pub is_roster_member: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct BalanceConstraints {
    pub same_team: Vec<(String, String)>,
    pub split_pairs: Vec<(String, String)>,
    pub locked_blue: Vec<String>,
    pub locked_red: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TeamSummary {
    pub members: Vec<BalanceMember>,
    pub total_score: i32,
    pub mean_score: f64,
    pub spread: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TeamPlan {
    pub repeat_cost: u64,
    pub most_balanced: bool,
    pub recommended: bool,
    pub simulated: bool,
    pub blue: TeamSummary,
    pub red: TeamSummary,
    pub score_gap: f64,
    pub blue_win_prob: f64,
    pub prob_gap: f64,
}
