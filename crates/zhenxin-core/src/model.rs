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
    pub min_roster_matches: usize,
    pub min_duration_secs: i32,
    pub perf_weight: f64,
    pub display_base: i32,
    pub display_scale: f64,
    pub tau: f64,
}

impl Default for ScoringConfig {
    fn default() -> Self {
        Self {
            min_roster_matches: 6,
            min_duration_secs: 300,
            perf_weight: 0.15,
            display_base: 1500,
            display_scale: 40.0,
            tau: 0.083,
        }
    }
}

impl ScoringConfig {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=10).contains(&self.min_roster_matches) || self.min_duration_secs < 0 {
            return Err("名单人数须为 1 到 10，最短时长不能为负".into());
        }
        if !(0.0..=0.3).contains(&self.perf_weight) {
            return Err("表现权重须为 0 到 0.30".into());
        }
        if !self.display_scale.is_finite()
            || self.display_scale <= 0.0
            || !self.tau.is_finite()
            || self.tau < 0.0
            || !self.tau.powi(2).is_finite()
        {
            return Err("显示比例须为有限正数，漂移参数须为可平方的非负数".into());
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
#[serde(rename_all = "camelCase")]
pub struct PlayerRating {
    pub mu: f64,
    pub sigma: f64,
    pub display_score: i32,
    pub confidence: ConfidenceLevel,
    pub games_count: usize,
    pub wins: usize,
    pub losses: usize,
    pub last_delta: i32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct PlayerStats {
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
    pub received: usize,
    pub inserted: usize,
    pub skipped_existing: usize,
    #[serde(default)]
    pub updated_existing: usize,
    pub valid_custom: usize,
    pub recomputed: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RosterResponse {
    pub config: ScoringConfig,
    pub players: Vec<PlayerProfile>,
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
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RatingEntry {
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
#[serde(rename_all = "camelCase")]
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
    pub blue: TeamSummary,
    pub red: TeamSummary,
    pub score_gap: f64,
    pub blue_win_prob: f64,
    pub prob_gap: f64,
}
