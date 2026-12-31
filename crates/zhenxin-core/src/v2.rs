//! V2 只传输计算结果；胜率、排名和分组没有客户端计算入口。
use crate::{
    BalanceConstraints, ContributionV3, LobbyMemberQuery, ScoringConfig, SettlementV3, TeamPlan,
    V3Coverage,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

pub const API_VERSION: u32 = 2;
pub const LEGACY_SNAPSHOT_UNSUPPORTED: &str = "LEGACY_SNAPSHOT_UNSUPPORTED";

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RatingStatus {
    Rated,
    #[default]
    Archived,
    Review,
}

#[derive(Debug, Default, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContributionQuality {
    Full,
    WithoutTurrets,
    OutcomeOnly,
    #[default]
    Unavailable,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchDecision {
    pub status: RatingStatus,
    pub reason_codes: Vec<String>,
    pub blue_roster: usize,
    pub red_roster: usize,
    pub contribution_quality: ContributionQuality,
    pub prediction: Option<MatchPrediction>,
}

impl MatchDecision {
    pub fn explanation(&self) -> String {
        self.reason_codes
            .iter()
            .map(|s| match s.as_str() {
                "ROSTER_BOTH_TEAMS" => "双方名单人数达标",
                "REGISTERED" => "赛前登记吻合",
                "MANUAL_INCLUDE" => "管理员确认内战",
                "MANUAL_EXCLUDE" => "管理员排除",
                "INSUFFICIENT_ROSTER" => "名单不足，待确认",
                "PENDING_HISTORY" => "历史变更待发布",
                "AUTO_RECALCULATING" => "战绩已收录，正在自动重算",
                "PRESEASON" => "预赛季，仅供复盘",
                "INGEST_CONFLICT" => "补传存在冲突，仍使用原战报",
                "LEGACY" => "V1 快照，等待管理员切换",
                "UNKNOWN_QUEUE" => "待核实队列",
                "UNSUPPORTED_MODE" => "非自定义海克斯大乱斗",
                "NOT_5V5" => "非 5v5，仅供复盘",
                "EARLY_SURRENDER" => "提前投降",
                "TOO_SHORT" => "时长不足",
                "INVALID_IDENTITY" => "参赛身份缺失或重复",
                "INVALID_OUTCOME" => "胜负数据异常",
                "MISSING_GAME_TYPE" => "战报缺少对局类型",
                "CRITICAL_STATS_UNAVAILABLE" => "关键统计不足，仅按胜负结算",
                "V3_OUTCOME_ONLY" => "仅分配共同胜负分池，不调幅、不评奖",
                "TIMELINE_UNAVAILABLE" => "时间线未核验，双方停用交换、开团、支援及事件修正",
                "CONTROL_UNAVAILABLE" => "控制数据不全，双方停用控制与开团项",
                "SURRENDER_UNKNOWN" => "普通投降状态未知，不扣末段分",
                "SURRENDER_CONFIRMED" => "普通投降，不扣末段分",
                "TURRETS_UNAVAILABLE" => "塔伤数据不全，双方停用推塔项",
                "RECENT_OVERLAP" => "90 分钟内与已确认内战至少重合 8 人",
                "RETURNING_GUEST" => "有回访替补",
                other => other,
            })
            .collect::<Vec<_>>()
            .join("、")
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchPrediction {
    pub blue_win_probability: f64,
    pub history_confidence: f64,
    pub balance_factor: f64,
    pub repeat_factor: f64,
    pub personal_weight: f64,
    pub outcome_weight: f64,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contribution {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v3: Option<ContributionV3>,
    pub score: f64,
    pub raw: f64,
    pub participation: f64,
    pub output: f64,
    pub frontline: f64,
    pub turrets: f64,
    pub survival: f64,
    pub badge: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SkillEvent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v3: Option<SettlementV3>,
    pub mu_before: f64,
    pub sigma_before: f64,
    pub mu_after: f64,
    pub sigma_after: f64,
    pub personal_residual: f64,
    pub outcome_residual: f64,
    pub personal_delta: f64,
    pub outcome_delta: f64,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BalanceRequest {
    pub members: Vec<LobbyMemberQuery>,
    #[serde(default)]
    pub constraints: BalanceConstraints,
    #[serde(default)]
    pub adjustments: HashMap<String, i32>,
    pub run_id: String,
    pub roster_revision: i64,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BalanceResponse {
    pub run_id: String,
    pub rule_version: String,
    pub roster_revision: i64,
    pub plans: Vec<TeamPlan>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RegistrationRequest {
    pub platform_id: String,
    pub puuids: Vec<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LobbyRegistration {
    pub id: String,
    pub platform_id: String,
    pub puuids: Vec<String>,
    pub created_at: i64,
    pub expires_at: i64,
    pub state: String,
    pub game_id: Option<i64>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewItem {
    pub platform_id: String,
    pub game_id: i64,
    pub game_creation_ms: i64,
    pub blue_roster: usize,
    pub red_roster: usize,
    pub reason: String,
    pub overlap: usize,
    pub minutes_apart: Option<i64>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GuestSummary {
    pub subject_id: String,
    pub account_label: String,
    pub games_count: usize,
    pub display_score: i32,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEntry {
    pub action: String,
    pub reason: String,
    pub created_at: i64,
    pub role: String,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RatingRuleVersion {
    pub id: String,
    pub config: ScoringConfig,
    pub active: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RatingRun {
    pub id: String,
    pub status: String,
    pub parent_id: Option<String>,
    pub rule_version: String,
    pub created_at: i64,
    pub reason: String,
    pub error: Option<String>,
    pub active: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunDiff {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seasons: Vec<crate::SeasonSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v3: Option<V3Coverage>,
    pub before_matches: usize,
    pub after_matches: usize,
    pub before_ranked: usize,
    pub after_ranked: usize,
    pub players: Vec<PlayerChange>,
    pub matches: Vec<DecisionChange>,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PlayerChange {
    pub display_name: String,
    pub before_rank: Option<usize>,
    pub after_rank: Option<usize>,
    pub before_score: i32,
    pub after_score: i32,
    pub before_games: usize,
    pub after_games: usize,
    pub before_mvp: usize,
    pub after_mvp: usize,
    pub before_svp: usize,
    pub after_svp: usize,
    pub before_streak_points: usize,
    pub after_streak_points: usize,
    pub identity_changed: bool,
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionChange {
    pub platform_id: String,
    pub game_id: i64,
    pub reason: String,
    pub was_rated: bool,
    pub is_rated: bool,
}

/// 客户端自报的当前登录账号。服务端不校验账号归属，不从同步目标或房间成员推断。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClientAccount {
    pub puuid: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchupStats {
    pub games: usize,
    pub wins: usize,
    /// 当前登录账号视角，范围 0～1；没有样本时为 null。
    pub win_rate: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerMatchup {
    pub player_id: Option<String>,
    pub guest_puuid: Option<String>,
    pub display_name: String,
    pub ally: MatchupStats,
    pub enemy: MatchupStats,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchupsResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season_id: Option<i64>,
    pub run_id: String,
    pub rule_version: String,
    pub roster_revision: i64,
    pub players: Vec<PlayerMatchup>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CustomMatchQuery {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub season_id: Option<i64>,
    pub keyword: String,
    pub status: Option<RatingStatus>,
    pub since_ms: Option<i64>,
    pub page: usize,
    pub page_size: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomMatchSummary {
    #[serde(default)]
    pub recalculating: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season_id: Option<i64>,
    pub platform_id: String,
    pub game_id: i64,
    pub game_creation_ms: i64,
    pub game_duration: i32,
    pub game_mode: String,
    pub status: RatingStatus,
    pub blue: Vec<String>,
    pub red: Vec<String>,
    /// 非蓝红两队的参与者，保留名单但不推断胜方。
    #[serde(default)]
    pub other: Vec<String>,
    pub winning_team: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomMatchesResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub season_id: Option<i64>,
    pub run_id: String,
    pub rule_version: String,
    pub roster_revision: i64,
    pub total_matches: usize,
    pub page: usize,
    pub page_size: usize,
    pub matches: Vec<CustomMatchSummary>,
}
