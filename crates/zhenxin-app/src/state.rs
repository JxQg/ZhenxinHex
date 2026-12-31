//! ZhenxinHex 桌面客户端核心状态定义。
//!
//! 集中管理导航视图、服务端连接与权限角色、LCU 状态、同步进度、战绩详情、
//! 排行榜及房间分队所需的内存状态，由后台 Tokio 线程通过通道单向更新。

use crate::config::GithubMirrorPreset;
use std::collections::{HashMap, HashSet};
use zhenxin_core::{
    AuthRole, AutoRecalculation, BalanceConstraints, BalanceRequest, BalanceResponse,
    LobbyMemberQuery, LobbyRegistration, LobbyResolveResponse, MatchDetailResponse, PlayerProfile,
    PlayerRecordResponse, RatingStatusResponse, RegistrationRequest, ResolvedLobbyMember,
    RosterResponse, ScoringConfig, TeamPlan,
};

/// 融合顶栏主导航页面。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NavTab {
    #[default]
    Record,
    CustomMatches,
    Matchups,
    Roster,
    Room,
    Admin,
    Settings,
}

impl NavTab {
    pub fn label(self) -> &'static str {
        match self {
            Self::Record => "战绩",
            Self::CustomMatches => "总战绩",
            Self::Matchups => "敌友胜率",
            Self::Roster => "排行榜",
            Self::Room => "房间分队",
            Self::Admin => "管理",
            Self::Settings => "设置",
        }
    }
}

/// 右侧多态联动抽屉页签。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DockTab {
    #[default]
    Room,
    Friends,
}

impl DockTab {
    pub fn label(self) -> &'static str {
        match self {
            Self::Room => "房间",
            Self::Friends => "好友",
        }
    }
}

/// 从对局详情一键添加成员的目标玩家信息。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParticipantAddTarget {
    pub puuid: String,
    pub platform_id: String,
    pub game_name: String,
    pub tag_line: String,
    pub display_name: String,
}

/// 战绩查询键，用于按请求内容去重与拦截乱序旧响应。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordQueryKey {
    pub player_id: String,
    pub season_id: Option<i64>,
    pub champion_id: Option<i32>,
    pub page: usize,
    pub page_size: usize,
    pub rated_only: bool,
}

/// 操作反馈的目标作用域，避免异步结果路由到无关页面。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FeedbackScope {
    #[default]
    Global,
    RecordDetail(u64),
    Roster,
    Friends,
    Room,
    Admin,
}

/// 当前连接的 LOL 客户端召唤师摘要。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SummonerSnapshot {
    pub puuid: String,
    pub game_name: String,
    pub tag_line: String,
    pub display_name: String,
    #[allow(dead_code)]
    pub summoner_level: i32,
    #[allow(dead_code)]
    pub profile_icon_id: i32,
}

impl SummonerSnapshot {
    /// 返回用于界面展示与上传标识的完整 Riot ID 或召唤师名。
    pub fn full_name(&self) -> String {
        if !self.game_name.is_empty() && !self.tag_line.is_empty() {
            format!("{}#{}", self.game_name, self.tag_line)
        } else if !self.game_name.is_empty() {
            self.game_name.clone()
        } else {
            self.display_name.clone()
        }
    }
}

/// 召唤师查找来源，用于隔离名单添加与管理员绑号状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LookupTarget {
    RosterAdd,
    AdminBind,
}

/// 独立的 LCU 召唤师查找状态。
#[derive(Clone, Debug, Default)]
pub struct LookupState {
    pub seq: u64,
    pub query: String,
    pub loading: bool,
    pub result: Option<SummonerSnapshot>,
    pub error: Option<String>,
}

impl LookupState {
    pub fn invalidate(&mut self) {
        self.seq = self.seq.wrapping_add(1);
        self.query.clear();
        self.loading = false;
        self.result = None;
        self.error = None;
    }
}

/// 清洗从游戏客户端复制的 Riot ID / 召唤师名（移除不可见双向隔离与零宽字符）。
pub fn sanitize_riot_query(raw: &str) -> String {
    raw.chars()
        .filter(|c| {
            !matches!(
                *c,
                '\u{200B}'..='\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2060}'..='\u{2069}'
                    | '\u{FEFF}'
            )
        })
        .map(|c| if c == '＃' { '#' } else { c })
        .collect::<String>()
        .trim()
        .to_string()
}

/// 当前连接的 LOL 客户端好友摘要。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FriendSnapshot {
    pub puuid: String,
    pub platform_id: String,
    pub game_name: String,
    pub tag_line: String,
    pub display_name: String,
    pub availability: String,
    pub group_name: String,
}

impl FriendSnapshot {
    /// 返回用于界面展示与新增名单的完整 Riot ID 或名称。
    pub fn full_name(&self) -> String {
        if !self.game_name.is_empty() && !self.tag_line.is_empty() {
            format!("{}#{}", self.game_name, self.tag_line)
        } else if !self.game_name.is_empty() {
            self.game_name.clone()
        } else {
            self.display_name.clone()
        }
    }

    /// 返回在线状态的中文文案。
    pub fn availability_label(&self) -> &'static str {
        match self.availability.as_str() {
            "chat" => "在线",
            "dnd" => "游戏中",
            "away" => "离开",
            "mobile" => "手机在线",
            "offline" => "离线",
            _ => "未知",
        }
    }
}

/// LCU 客户端连接与游戏阶段状态。
#[derive(Clone, Debug, Default)]
pub struct LcuStatus {
    pub connected: bool,
    pub phase: String,
    pub platform_id: String,
    pub summoner: Option<SummonerSnapshot>,
    #[allow(dead_code)]
    pub last_error: Option<String>,
}

impl LcuStatus {
    pub fn logged_in(&self) -> Option<&SummonerSnapshot> {
        self.summoner
            .as_ref()
            .filter(|s| self.connected && zhenxin_core::valid_capture_account(&s.puuid))
    }

    /// 返回中文阶段名称。
    pub fn phase_label(&self) -> &'static str {
        if !self.connected {
            return "未检测到客户端";
        }
        match self.phase.as_str() {
            "None" | "" => "大厅空闲",
            "Lobby" => "房间中",
            "Matchmaking" => "匹配中",
            "ReadyCheck" => "对局确认",
            "ChampSelect" => "英雄选择",
            "GameStart" => "即将开始",
            "InProgress" => "对局进行中",
            "Reconnect" => "等待重连",
            "WaitingForStats" => "等待结算",
            "PreEndOfGame" => "结算准备",
            "EndOfGame" => "对局结算",
            _ => "已连接",
        }
    }
}

/// 自建服务端连接与鉴权角色状态。
#[derive(Clone, Debug, Default)]
pub struct ServerStatus {
    pub connected: bool,
    pub checking: bool,
    pub role: Option<AuthRole>,
    pub version: Option<String>,
    pub error: Option<String>,
    #[allow(dead_code)]
    pub last_checked_at: Option<i64>,
}

impl ServerStatus {
    pub fn role_label(&self) -> &'static str {
        match self.role {
            Some(AuthRole::Admin) => "Admin",
            Some(AuthRole::Member) => "Member",
            None => "未认证",
        }
    }
}

/// 管理员服务器密钥的服务端校验状态。
#[derive(Clone, Debug, Default)]
pub struct AdminAuthStatus {
    pub configured: bool,
    pub verified: bool,
    pub checking: bool,
    pub error: Option<String>,
}

/// 增量/全量同步任务状态。
#[derive(Clone, Debug, Default)]
pub struct SyncStatus {
    pub running: bool,
    pub label: String,
    pub done: usize,
    pub total: usize,
    pub last_sync_at: Option<i64>,
    pub last_summary: Option<String>,
    pub last_error: Option<String>,
    /// 最近一次同步失败是否由服务端连接/网络错误引起（用于重连后精准清理）。
    pub last_error_is_server_conn: bool,
}

/// GitHub Release 发布的可用更新版本信息。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    #[allow(dead_code)]
    pub tag_name: String,
    pub notes: String,
    pub html_url: String,
    #[allow(dead_code)]
    pub published_at: Option<String>,
    pub installer_name: String,
    pub installer_url: String,
    pub installer_size: Option<u64>,
    pub sha256_url: Option<String>,
    /// 是否来自官方 GitHub API 且同时匹配规范命名的安装包与 `.sha256` 校验资产。
    pub official_verified: bool,
    /// 仅由内置公钥验签成功的清单填写；绝不使用代理返回的裸摘要。
    pub signed_sha256: Option<String>,
}

impl ReleaseInfo {
    pub fn can_install(&self) -> bool {
        (self.official_verified && self.sha256_url.is_some()) || self.signed_sha256.is_some()
    }
}

/// 客户端自动更新流程阶段。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum UpdatePhase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Installing,
    Error,
}

/// 客户端自动更新界面状态。
#[derive(Clone, Debug, Default)]
pub struct UpdateState {
    pub phase: UpdatePhase,
    pub release: Option<ReleaseInfo>,
    pub active_task_id: Option<u64>,
    pub downloaded_bytes: u64,
    pub total_bytes: Option<u64>,
    pub message: Option<String>,
    pub error: Option<String>,
    #[allow(dead_code)]
    pub last_checked_at: Option<i64>,
}

/// 当前正式名单的版本；同一 run 内也可能修改名单资料和账号归属。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RosterPublication {
    pub run_id: String,
    pub rule_version: String,
    pub roster_revision: i64,
    pub season_id: Option<i64>,
}

impl RosterPublication {
    pub fn matches(&self, run_id: &str, rule_version: &str, roster_revision: i64) -> bool {
        self.run_id == run_id
            && self.rule_version == rule_version
            && self.roster_revision == roster_revision
    }
}

impl From<&RosterResponse> for RosterPublication {
    fn from(roster: &RosterResponse) -> Self {
        Self {
            run_id: roster.run_id.clone(),
            rule_version: roster.rule_version.clone(),
            roster_revision: roster.roster_revision,
            season_id: roster.season_id,
        }
    }
}

/// 名单排行榜快照（支持离线本地缓存）。
#[derive(Clone, Debug, Default)]
pub struct RosterState {
    pub run_id: String,
    pub rule_version: String,
    pub roster_revision: i64,
    pub season_id: Option<i64>,
    pub seasons: Vec<zhenxin_core::SeasonSummary>,
    pub config: ScoringConfig,
    pub players: Vec<PlayerProfile>,
    pub pending_puuids: HashSet<String>,
    pub recalculating_puuids: HashSet<String>,
    pub auto_recalculation: Option<AutoRecalculation>,
    pub(crate) rating_status: Option<RatingStatusResponse>,
    pub(crate) expected_run: Option<String>,
    pub client_puuids: HashSet<String>,
    pub total_matches: usize,
    pub valid_matches: usize,
    #[allow(dead_code)]
    pub updated_at: i64,
    pub from_offline_cache: bool,
    pub loading: bool,
    pub error: Option<String>,
}

impl RosterState {
    pub fn supports_auto_recalculation(&self) -> bool {
        !self.from_offline_cache && self.auto_recalculation.is_some()
    }

    pub fn rating_task(&self) -> Option<&AutoRecalculation> {
        if !self.supports_auto_recalculation() {
            return None;
        }
        self.rating_status
            .as_ref()
            .map(|s| &s.auto_recalculation)
            .or(self.auto_recalculation.as_ref())
    }

    pub fn apply_rating_status(&mut self, status: RatingStatusResponse) -> bool {
        if self.from_offline_cache
            || status.run_id.is_empty()
            || status.roster_revision < self.roster_revision
            || self
                .rating_status
                .as_ref()
                .is_some_and(|old| old == &status || status.roster_revision < old.roster_revision)
        {
            return false;
        }
        self.rating_status = Some(status);
        true
    }

    pub fn awaiting_rating_publication(&self) -> bool {
        self.expected_run.is_some()
            || self.rating_status.as_ref().is_some_and(|s| {
                s.run_id != self.run_id || s.roster_revision != self.roster_revision
            })
    }

    pub fn enrollment_status(&self, puuid: &str) -> Option<RatingWork> {
        if self.recalculating_puuids.contains(puuid) {
            Some(RatingWork::automatic(
                self.rating_task().or(self.auto_recalculation.as_ref()),
            ))
        } else if self.pending_puuids.contains(puuid) {
            Some(RatingWork::AwaitingPublication)
        } else {
            None
        }
    }

    pub fn matches_publication(
        &self,
        run_id: &str,
        rule_version: &str,
        roster_revision: i64,
    ) -> bool {
        !self.from_offline_cache
            && !self.awaiting_rating_publication()
            && !run_id.is_empty()
            && !rule_version.is_empty()
            && self.run_id == run_id
            && self.rule_version == rule_version
            && self.roster_revision == roster_revision
    }

    pub fn publication(&self) -> Option<RosterPublication> {
        (!self.from_offline_cache && !self.awaiting_rating_publication() && !self.run_id.is_empty())
            .then(|| RosterPublication {
                run_id: self.run_id.clone(),
                rule_version: self.rule_version.clone(),
                roster_revision: self.roster_revision,
                season_id: self.season_id,
            })
    }

    pub fn apply_response(&mut self, resp: RosterResponse, from_cache: bool) {
        if !from_cache
            && self.expected_run.as_ref().is_some_and(|run| {
                run == &resp.run_id || resp.roster_revision > self.roster_revision
            })
        {
            self.expected_run = None;
        }
        if from_cache
            || resp.auto_recalculation.is_none()
            || self.rating_status.as_ref().is_some_and(|s| {
                resp.roster_revision > s.roster_revision
                    || (resp.roster_revision == s.roster_revision
                        && (resp.run_id == s.run_id || resp.run_id != self.run_id))
            })
        {
            self.rating_status = None;
        }
        self.run_id = resp.run_id;
        self.rule_version = resp.rule_version;
        self.roster_revision = resp.roster_revision;
        self.season_id = resp.season_id;
        self.seasons = resp.seasons;
        self.config = resp.config;
        self.players = resp.players;
        self.client_puuids = resp.client_puuids.into_iter().collect();
        self.pending_puuids = resp.pending_puuids.into_iter().collect();
        self.recalculating_puuids = resp.recalculating_puuids.into_iter().collect();
        self.auto_recalculation = resp.auto_recalculation;
        self.total_matches = resp.total_matches;
        self.valid_matches = resp.valid_matches;
        self.updated_at = resp.updated_at;
        self.from_offline_cache = from_cache;
        self.loading = false;
        self.error = None;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RatingWork {
    Recalculating,
    Failed,
    AwaitingPublication,
}

impl RatingWork {
    pub fn automatic(task: Option<&AutoRecalculation>) -> Self {
        if task.is_some_and(|task| task.status == "failed") {
            Self::Failed
        } else {
            Self::Recalculating
        }
    }

    pub fn for_match(
        task: Option<&AutoRecalculation>,
        current: Option<&AutoRecalculation>,
        pending_publication: bool,
    ) -> Option<Self> {
        if let Some(task) = task {
            let task = current
                .filter(|current| current.task_id == task.task_id)
                .unwrap_or(task);
            Some(Self::automatic(Some(task)))
        } else if pending_publication {
            Some(Self::AwaitingPublication)
        } else {
            None
        }
    }

    pub fn for_summary(recalculating: bool, task: Option<&AutoRecalculation>) -> Option<Self> {
        recalculating.then(|| Self::automatic(task))
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Recalculating => "自动重算中",
            Self::Failed => "自动重算失败",
            Self::AwaitingPublication => "待管理员发布",
        }
    }
}

/// 赛后浮窗也在个人战绩页展示详情，但不依附默认玩家的选择。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DetailSource {
    Personal,
    CustomMatches,
    Postgame,
}

/// 战绩页状态。
#[derive(Clone, Debug)]
pub struct RecordViewState {
    pub season_id: Option<i64>,
    pub selected_player_id: Option<String>,
    pub record: Option<PlayerRecordResponse>,
    pub record_req_id: u64,
    pub pending_record_query: Option<RecordQueryKey>,
    pub loaded_record_query: Option<RecordQueryKey>,
    /// 统计窗口：20 / 50 / 100 / 0（全部）。
    pub sample_limit: usize,
    pub champion_filter: Option<i32>,
    pub rated_only: bool,
    pub page: usize,
    pub page_size: usize,
    pub selected_match: Option<MatchDetailResponse>,
    pub detail_req_id: u64,
    /// 同一抽屉刷新只更新请求号；切换对局、关闭时才刷新会话号。
    pub detail_session_id: u64,
    pub detail_source: Option<DetailSource>,
    pub detail_target: Option<(String, i64)>,
    pub detail_season_id: Option<i64>,
    pub detail_dirty: bool,
    pub detail_feedback: Option<(bool, String)>,
    pub detail_error: Option<String>,
    pub loading_record: bool,
    pub loading_detail: bool,
    pub error: Option<String>,
    pub error_expires_at: Option<std::time::Instant>,
}

impl Default for RecordViewState {
    fn default() -> Self {
        Self {
            season_id: None,
            selected_player_id: None,
            record: None,
            record_req_id: 0,
            pending_record_query: None,
            loaded_record_query: None,
            sample_limit: 20,
            champion_filter: None,
            rated_only: true,
            page: 1,
            page_size: 15,
            selected_match: None,
            detail_req_id: 0,
            detail_session_id: 0,
            detail_source: None,
            detail_target: None,
            detail_season_id: None,
            detail_dirty: false,
            detail_feedback: None,
            detail_error: None,
            loading_record: false,
            loading_detail: false,
            error: None,
            error_expires_at: None,
        }
    }
}

impl RecordViewState {
    pub fn reset_detail(&mut self, source: Option<DetailSource>) {
        self.detail_req_id = self.detail_req_id.wrapping_add(1).max(1);
        self.detail_session_id = self.detail_session_id.wrapping_add(1).max(1);
        self.detail_source = source;
        self.detail_target = None;
        self.detail_season_id = None;
        self.selected_match = None;
        self.detail_dirty = false;
        self.detail_feedback = None;
        self.detail_error = None;
        self.loading_detail = false;
    }

    pub fn close_personal_detail(&mut self) {
        if self.detail_source == Some(DetailSource::Personal) {
            self.reset_detail(None);
        }
    }

    pub fn apply_detail_feedback(&mut self, session_id: u64, ok: bool, message: String) {
        if self.detail_target.is_some() && self.detail_session_id == session_id {
            self.detail_feedback = Some((ok, message));
        }
    }
}

/// 分组页模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RoomMode {
    #[default]
    Live,
    Manual,
}

pub const SCORE_NUDGE_STEP: i32 = 25;
pub const MAX_SCORE_NUDGE: i32 = 1000;

#[derive(Clone, Debug)]
pub enum RegistrationUpdate {
    Registered {
        registration: LobbyRegistration,
        lineup_verified: bool,
    },
    Cancelled,
    NoLongerOpen(String),
    Status {
        id: String,
        registration: Option<LobbyRegistration>,
    },
}

const REGISTRATION_EXPIRED: &str = "登记的开局有效期已结束，尚未开局请重新登记。";

/// 房间识别与房间分队状态。
#[derive(Clone, Debug, Default)]
pub struct RoomViewState {
    pub mode: RoomMode,
    pub(crate) other_constraints: BalanceConstraints,
    pub(crate) other_overrides: HashMap<String, i32>,
    /// 最近一份试算的确切输入，切换候选时不用现时名单反推。
    pub draft_request: Option<BalanceRequest>,
    /// 留在观战组的原参赛者仍保留约束；短暂离房也有 30 秒宽限。
    pub(crate) held: HashMap<String, (String, Option<std::time::Instant>)>,
    /// 实时 LCU 自定义房间内识别到的玩家列表。
    pub live_members: Vec<ResolvedLobbyMember>,
    /// 手动选人模式勾选的名单 `player.id` 列表。
    pub selected_offline_ids: Vec<String>,
    /// 仅用于模拟的相对调分；名单取 `player_id`，访客取 `puuid`。
    pub score_overrides: HashMap<String, i32>,
    pub constraints: BalanceConstraints,
    /// 待配对同队/拆开约束时的当前选中成员 ID。
    pub pending_pair_member: Option<String>,
    pub balance_req_id: u64,
    pub balancing: bool,
    pub registration_req_id: u64,
    pub registration_pending: bool,
    pub registration: Option<LobbyRegistration>,
    pub registration_status_error: Option<String>,
    pub registration_feedback: Option<String>,
    pub plans: Vec<TeamPlan>,
    pub current_plan_idx: usize,
    pub resolve_req_id: u64,
    pub resolving: bool,
    pub live_publication: Option<RosterPublication>,
    /// LCU 已核对的阵容；登记不依赖服务端的能力解析。
    pub live_puuids: Vec<String>,
    pub live_error: Option<String>,
    pub in_custom_lobby: bool,
    pub error: Option<String>,
    pub notice: Option<String>,
}

impl RoomViewState {
    pub fn switch_mode(&mut self, mode: RoomMode) {
        if mode == self.mode {
            return;
        }
        self.mode = mode;
        std::mem::swap(&mut self.constraints, &mut self.other_constraints);
        std::mem::swap(&mut self.score_overrides, &mut self.other_overrides);
        self.invalidate_plans();
        self.pending_pair_member = None;
        self.error = None;
    }

    pub fn reset_live(&mut self) {
        self.held.clear();
        if self.mode == RoomMode::Live {
            self.constraints = BalanceConstraints::default();
            self.score_overrides.clear();
            self.pending_pair_member = None;
            self.invalidate_plans();
        } else {
            self.other_constraints = BalanceConstraints::default();
            self.other_overrides.clear();
        }
        self.in_custom_lobby = false;
        self.live_puuids.clear();
        self.clear_live_scores();
        self.live_error = None;
        self.resolving = false;
    }

    pub fn observe_seats(
        &mut self,
        snapshot: &zhenxin_lcu::RoomSnapshot,
        now: std::time::Instant,
    ) -> bool {
        let seated = |account: &str| snapshot.members.iter().any(|m| m.puuid == account);
        for m in &self.live_members {
            self.held
                .entry(m.puuid.clone())
                .or_insert((Self::member_key(m), None));
        }
        let mut changed = false;
        self.held.retain(|id, (_, left)| {
            if seated(id) {
                *left = None;
                return true;
            }
            if snapshot.members.len() < 10 {
                if snapshot.spectators.iter().any(|m| m.puuid == *id) {
                    *left = None;
                    return true;
                }
                if now
                    .saturating_duration_since(*left.get_or_insert(now))
                    .as_secs()
                    < 30
                {
                    return true;
                }
            }
            changed = true;
            false
        });
        if self.mode == RoomMode::Live
            && (changed
                || self.draft_request.as_ref().is_some_and(|req| {
                    snapshot
                        .members
                        .iter()
                        .any(|m| !req.members.iter().any(|d| d.puuid == m.puuid))
                }))
        {
            self.invalidate_plans();
        }
        changed
    }

    pub fn held_keys(&self) -> impl Iterator<Item = String> + '_ {
        self.held
            .iter()
            .filter(|(id, _)| !self.live_puuids.contains(id))
            .map(|(_, (key, _))| key.clone())
    }

    pub fn draft_matches(&self, roster: &RosterState) -> bool {
        self.draft_request.as_ref().is_some_and(|request| {
            self.live_publication.is_some()
                && self.live_publication == roster.publication()
                && request.run_id == roster.run_id
                && request.roster_revision == roster.roster_revision
                && request.members.len() == self.live_puuids.len()
                && request
                    .members
                    .iter()
                    .all(|m| self.live_puuids.contains(&m.puuid))
        })
    }

    /// 返回当前生效的分组成员池。
    pub fn active_members(&self, roster: &[PlayerProfile]) -> Vec<ResolvedLobbyMember> {
        match self.mode {
            RoomMode::Live => self.live_members.clone(),
            RoomMode::Manual => {
                let selected: HashSet<&str> = self
                    .selected_offline_ids
                    .iter()
                    .map(String::as_str)
                    .collect();
                roster
                    .iter()
                    .filter(|p| selected.contains(p.id.as_str()))
                    .map(|p| {
                        let acc = p
                            .accounts
                            .iter()
                            .find(|a| a.is_primary && !a.puuid.is_empty())
                            .or_else(|| p.accounts.iter().find(|a| !a.puuid.is_empty()));
                        let (puuid, label) = acc
                            .map(|a| (a.puuid.clone(), format!("{}#{}", a.game_name, a.tag_line)))
                            .unwrap_or_else(|| (p.id.clone(), p.display_name.clone()));
                        ResolvedLobbyMember {
                            puuid,
                            player_id: Some(p.id.clone()),
                            display_name: p.display_name.clone(),
                            account_label: label,
                            is_roster_member: true,
                            score: p.rating.display_score,
                            mu: p.rating.mu,
                            sigma: p.rating.sigma,
                            confidence: p.rating.confidence,
                            games_count: p.rating.games_count,
                        }
                    })
                    .collect()
            }
        }
    }

    /// 获取用于参与分队计算的成员稳定键。
    pub fn member_key(member: &ResolvedLobbyMember) -> String {
        member
            .player_id
            .clone()
            .unwrap_or_else(|| member.puuid.clone())
    }

    /// 应用临时改分后的展示分数。
    pub fn effective_score(&self, member: &ResolvedLobbyMember) -> i32 {
        let key = Self::member_key(member);
        member.score.saturating_add(self.score_adjustment(&key))
    }

    pub fn score_adjustment(&self, key: &str) -> i32 {
        self.score_overrides.get(key).copied().unwrap_or_default()
    }

    pub fn nudge(&mut self, key: String, delta: i32) -> bool {
        if delta != SCORE_NUDGE_STEP && delta != -SCORE_NUDGE_STEP {
            return false;
        }
        let current = self.score_adjustment(&key);
        let next = current
            .saturating_add(delta)
            .clamp(-MAX_SCORE_NUDGE, MAX_SCORE_NUDGE);
        if next == current {
            return false;
        }
        if next == 0 {
            self.score_overrides.remove(&key);
        } else {
            self.score_overrides.insert(key, next);
        }
        true
    }

    pub fn invalidate_plans(&mut self) {
        self.draft_request = None;
        self.balance_req_id = self.balance_req_id.wrapping_add(1);
        self.balancing = false;
        self.plans.clear();
        self.current_plan_idx = 0;
        self.notice = None;
    }

    pub fn accepts_balance(&self, req_id: u64) -> bool {
        self.balancing && self.balance_req_id == req_id
    }

    pub fn clear_live_scores(&mut self) {
        self.live_members.clear();
        self.live_publication = None;
        if self.mode == RoomMode::Live {
            self.invalidate_plans();
        }
    }

    pub fn refresh_seats(&mut self) {
        self.live_members.clear();
        self.live_publication = None;
        if self.mode == RoomMode::Live && self.balancing {
            self.invalidate_plans();
        }
    }

    pub fn matches_registration(&self, registration: &LobbyRegistration) -> bool {
        let mut ids = registration.puuids.clone();
        ids.sort_unstable();
        self.in_custom_lobby && self.live_puuids == ids
    }

    pub fn active_registration(&self, now_ms: i64) -> Option<&LobbyRegistration> {
        self.registration
            .as_ref()
            .filter(|reg| reg.state == "open" && reg.expires_at > now_ms)
    }

    pub fn expire_registration(&mut self, now_ms: i64) -> bool {
        let Some(reg) = self.registration.as_mut() else {
            return false;
        };
        if reg.state != "open" || reg.expires_at > now_ms {
            return false;
        }
        // 保留 ID，下一次进房仍可查到有效期内开局、随后才被服务端匹配的对局。
        reg.state = "expired".into();
        self.registration_feedback = Some(REGISTRATION_EXPIRED.into());
        true
    }

    pub fn registration_to_poll(&self) -> Option<&str> {
        self.registration.as_ref().and_then(|reg| {
            matches!(reg.state.as_str(), "open" | "expired" | "unavailable")
                .then_some(reg.id.as_str())
        })
    }

    pub fn accepts_registration_status(&self, generation: u64, id: &str) -> bool {
        !self.registration_pending
            && self.registration_req_id == generation
            && self.registration_to_poll() == Some(id)
    }

    pub fn reset_registration(&mut self) {
        self.registration_req_id = self.registration_req_id.wrapping_add(1);
        self.registration_pending = false;
        self.registration = None;
        self.registration_status_error = None;
        self.registration_feedback = None;
    }

    pub fn apply_registration_status(
        &mut self,
        id: &str,
        result: Result<Option<LobbyRegistration>, String>,
        now_ms: i64,
    ) {
        let Some(current) = self.registration.as_ref().filter(|reg| reg.id == id) else {
            return;
        };
        match result {
            Ok(Some(reg)) => {
                let mut known_ids = current.puuids.clone();
                let mut reported_ids = reg.puuids.clone();
                known_ids.sort_unstable();
                reported_ids.sort_unstable();
                if reg.id != current.id
                    || !reg.platform_id.eq_ignore_ascii_case(&current.platform_id)
                    || known_ids != reported_ids
                    || !matches!(
                        reg.state.as_str(),
                        "open" | "expired" | "cancelled" | "matched" | "ambiguous"
                    )
                {
                    self.registration_status_error =
                        Some("服务端返回的登记身份或状态不符，未更新登记。".into());
                    return;
                }
                self.apply_registration_snapshot(reg, now_ms);
            }
            Ok(None) => {
                self.registration = None;
                self.registration_status_error = None;
                self.registration_feedback =
                    Some("服务端已找不到该登记，可重新登记当前阵容。".into());
            }
            Err(error) => self.registration_status_error = Some(error),
        }
    }

    fn apply_registration_snapshot(&mut self, reg: LobbyRegistration, now_ms: i64) {
        self.registration_status_error = None;
        let message = match reg.state.as_str() {
            "open" => None,
            "expired" => Some(REGISTRATION_EXPIRED.to_owned()),
            "cancelled" => Some("该登记已取消，可重新登记当前阵容。".into()),
            "matched" => Some(reg.game_id.map_or_else(
                || "该登记已关联对局。".into(),
                |id| format!("该登记已关联对局 #{id}。"),
            )),
            "ambiguous" => Some("该登记匹配不唯一，待管理员核实。".into()),
            _ => Some("服务端返回未知登记状态，未确认登记。".into()),
        };
        self.registration = Some(reg);
        self.registration_feedback = message;
        self.expire_registration(now_ms);
    }

    pub fn apply_registration(
        &mut self,
        update: RegistrationUpdate,
        platform_id: &str,
        now_ms: i64,
    ) {
        let message = match update {
            RegistrationUpdate::Registered {
                registration: reg,
                lineup_verified,
            } if reg.platform_id.eq_ignore_ascii_case(platform_id) && !reg.id.is_empty() => {
                let matches = lineup_verified && self.matches_registration(&reg);
                self.apply_registration_snapshot(reg, now_ms);
                if self.active_registration(now_ms).is_some() && !matches {
                    self.registration_feedback = Some(
                        "登记已提交，但未能确认仍是原阵容；若已换人，请取消原登记后重新登记。"
                            .into(),
                    );
                }
                return;
            }
            RegistrationUpdate::Registered { .. } => {
                "服务端返回的登记不属于当前大区或缺少登记 ID。"
            }
            RegistrationUpdate::Cancelled => {
                self.registration = None;
                self.registration_status_error = None;
                "已取消本局登记。"
            }
            RegistrationUpdate::NoLongerOpen(error) => {
                if let Some(reg) = self.registration.as_mut() {
                    // DELETE 已确认它不能取消，但需继续查询以区分已匹配、过期等状态。
                    reg.state = "unavailable".into();
                }
                self.registration_status_error = Some(error);
                "原登记已不存在或不再开放，未执行取消。"
            }
            RegistrationUpdate::Status { id, registration } => {
                self.apply_registration_status(&id, Ok(registration), now_ms);
                return;
            }
        };
        self.registration_feedback = Some(message.into());
    }

    pub fn registration_request(&self, platform_id: &str) -> Result<RegistrationRequest, String> {
        if self.mode != RoomMode::Live || !self.in_custom_lobby {
            return Err("只能登记实时自定义房间，请重新识别房间".into());
        }
        if platform_id.trim().is_empty() {
            return Err("未检测到游戏大区，请稍后重试".into());
        }
        let mut puuids = self.live_puuids.clone();
        puuids.sort_unstable();
        puuids.dedup();
        if self.live_puuids.len() != 10
            || puuids.len() != 10
            || puuids.iter().any(|id| id.trim().is_empty())
        {
            return Err("登记需要 10 个不同的有效参赛账号，不含观战者和机器人".into());
        }
        Ok(RegistrationRequest {
            platform_id: platform_id.trim().to_ascii_uppercase(),
            puuids,
        })
    }

    pub fn balance_request(&self, roster: &RosterState) -> Result<BalanceRequest, String> {
        let publication = roster
            .publication()
            .ok_or("离线快照只供查看，请联网刷新名单后再分队")?;
        if self.mode == RoomMode::Live
            && (!self.in_custom_lobby
                || self.live_error.is_some()
                || self.live_publication.as_ref() != Some(&publication))
        {
            return Err("请重新识别当前自定义房间后再分队".into());
        }
        let active = self.active_members(&roster.players);
        if !(2..=10).contains(&active.len()) || !active.len().is_multiple_of(2) {
            return Err("请选择 2 至 10 名偶数参赛者".into());
        }
        let mut keys = HashSet::new();
        let mut accounts = HashSet::new();
        let mut members = Vec::with_capacity(active.len());
        for m in active {
            if m.puuid.trim().is_empty()
                || !accounts.insert(m.puuid.clone())
                || !keys.insert(Self::member_key(&m))
            {
                return Err("参赛账号不完整或实际玩家重复，请检查房间成员".into());
            }
            let (game_name, tag_line) = m
                .account_label
                .rsplit_once('#')
                .unwrap_or((&m.account_label, ""));
            members.push(LobbyMemberQuery {
                puuid: m.puuid,
                game_name: game_name.to_owned(),
                tag_line: tag_line.to_owned(),
            });
        }
        if self.score_overrides.iter().any(|(key, delta)| {
            !keys.contains(key)
                || !(-MAX_SCORE_NUDGE..=MAX_SCORE_NUDGE).contains(delta)
                || delta % SCORE_NUDGE_STEP != 0
        }) {
            return Err("临时调分只能用于当前成员，且须为 ±1000 内的 25 分倍数".into());
        }
        Ok(BalanceRequest {
            members,
            constraints: self.constraints.clone(),
            adjustments: self.score_overrides.clone(),
            run_id: publication.run_id,
            roster_revision: publication.roster_revision,
        })
    }
}

/// 后台 Tokio 线程发往 UI 线程的状态更新事件。
#[derive(Clone, Debug)]
pub enum AppEvent {
    WelcomeVerified(Result<(), String>),
    LcuUpdated(LcuStatus),
    CommunityUpdated {
        config_gen: u64,
        puuid: String,
        update: crate::community::RoomUpdate,
    },
    Postgame {
        config_gen: u64,
        puuid: String,
        detail: Box<MatchDetailResponse>,
    },
    SeatsObserved {
        config_gen: u64,
        req_id: u64,
        snapshot: Box<zhenxin_lcu::RoomSnapshot>,
    },
    ServerStatusUpdated {
        config_gen: u64,
        probe_seq: u64,
        status: ServerStatus,
    },
    AdminStatusUpdated {
        config_gen: u64,
        verify_seq: u64,
        status: AdminAuthStatus,
    },
    AdminActionFeedback {
        config_gen: u64,
        verify_seq: u64,
        ok: bool,
        message: String,
    },
    SyncUpdated {
        config_gen: u64,
        status: SyncStatus,
        inserted_matches: usize,
    },
    RosterUpdated {
        config_gen: u64,
        roster: RosterResponse,
        from_offline_cache: bool,
    },
    RatingStatus {
        config_gen: u64,
        status: RatingStatusResponse,
    },
    RosterError {
        config_gen: u64,
        error: String,
    },
    StandingsLoaded {
        config_gen: u64,
        req_id: u64,
        result: Result<RosterResponse, crate::api::ApiError>,
    },
    MatchupsLoaded {
        config_gen: u64,
        req_id: u64,
        season_id: Option<i64>,
        result: Result<zhenxin_core::MatchupsResponse, crate::api::ApiError>,
    },
    CustomMatchesLoaded {
        config_gen: u64,
        req_id: u64,
        result: Result<zhenxin_core::CustomMatchesResponse, crate::api::ApiError>,
    },
    RecordLoaded {
        config_gen: u64,
        req_id: u64,
        query: RecordQueryKey,
        result: Box<Result<PlayerRecordResponse, String>>,
    },
    MatchDetailLoaded {
        config_gen: u64,
        req_id: u64,
        platform_id: String,
        game_id: i64,
        result: Box<Result<MatchDetailResponse, String>>,
    },
    AdminV2(crate::admin_v2::Response),
    LobbyObserved {
        config_gen: u64,
        req_id: u64,
        puuids: Vec<String>,
    },
    LobbyResolved {
        config_gen: u64,
        req_id: u64,
        publication: Option<RosterPublication>,
        result: Result<Option<LobbyResolveResponse>, String>,
    },
    BalanceFinished {
        config_gen: u64,
        req_id: u64,
        publication: RosterPublication,
        result: Result<BalanceResponse, String>,
    },
    RegistrationFinished {
        config_gen: u64,
        req_id: u64,
        result: Result<RegistrationUpdate, String>,
    },
    RegistrationStatusLoaded {
        config_gen: u64,
        generation: u64,
        id: String,
        result: Result<Option<LobbyRegistration>, String>,
    },
    ActionFeedback {
        config_gen: u64,
        scope: FeedbackScope,
        ok: bool,
        message: String,
    },
    EnrollFinished {
        config_gen: u64,
        puuid: String,
        scope: FeedbackScope,
        ok: bool,
        pending_review: bool,
        message: String,
    },
    /// 新增/绑定账号时通过 LCU 查找到的召唤师信息。
    SummonerLookedUp {
        target: LookupTarget,
        seq: u64,
        query: String,
        result: Result<SummonerSnapshot, String>,
    },
    /// 从 LCU 读取的好友列表（附带发起请求时的账号与大区标识）。
    FriendsLoaded {
        puuid: String,
        platform_id: String,
        result: Result<Vec<FriendSnapshot>, String>,
    },
    /// 异步加载完成的图标 PNG 原始字节（键形如 `champ:1`, `item:3031`, `spell:4`, `aug:kiwi:101`）。
    IconLoaded {
        icon_gen: u64,
        key: String,
        bytes: std::sync::Arc<[u8]>,
    },
    /// 游戏资源中文名称与图标路径目录。
    AssetCatalogLoaded(zhenxin_lcu::GameAssetCatalog),
    /// 自动更新状态变化。
    UpdateStateChanged(UpdateState),
    /// 安装包已下载并通过官方 SHA-256 校验，准备启动安装并退出当前进程。
    UpdateInstallerReady {
        task_id: u64,
        version: String,
        installer_path: String,
        expected_sha256: String,
    },
}

/// UI 线程向后台 Tokio 线程发送的命令。
#[derive(Clone, Debug)]
pub enum AppCommand {
    VerifyWelcome {
        server_url: String,
        token: String,
    },
    RoomAction(crate::community::RoomAction),
    RoomPreferences {
        auto_publish: bool,
        auto_balance: bool,
    },
    ReloadConfig {
        config_gen: u64,
        server_url: String,
        token: String,
        admin_token: String,
        auto_sync: bool,
        uploader_name: String,
    },
    /// 更新不涉及端点/令牌切换的同步与上传偏好（不递增 `config_gen`）。
    UpdateSyncPreferences {
        auto_sync: bool,
        uploader_name: String,
    },
    TestServerConnection,
    VerifyAdminKey,
    RefreshRoster,
    RefreshRatingStatus,
    SyncSelfMatches,
    SyncRosterMatches,
    LoadFriends,
    LoadStandings {
        config_gen: u64,
        req_id: u64,
        season_id: i64,
    },
    LoadMatchups {
        config_gen: u64,
        req_id: u64,
        puuid: String,
        season_id: Option<i64>,
    },
    LoadCustomMatches {
        config_gen: u64,
        req_id: u64,
        query: zhenxin_core::CustomMatchQuery,
    },
    LoadPlayerRecord {
        config_gen: u64,
        req_id: u64,
        query: RecordQueryKey,
    },
    LoadMatchDetail {
        config_gen: u64,
        req_id: u64,
        platform_id: String,
        game_id: i64,
    },
    ResolveLiveLobby,
    WatchRegistration {
        config_gen: u64,
        generation: u64,
        id: Option<String>,
    },
    BalanceLobby {
        req_id: u64,
        live: bool,
        publication: RosterPublication,
        request: BalanceRequest,
    },
    RegisterLobby {
        req_id: u64,
        request: RegistrationRequest,
    },
    CancelRegistration {
        req_id: u64,
        id: String,
    },
    CreatePlayer {
        scope: FeedbackScope,
        display_name: String,
        note: Option<String>,
        puuid: String,
        platform_id: String,
        game_name: String,
        tag_line: String,
    },
    #[allow(dead_code)]
    UpdatePlayer {
        player_id: String,
        display_name: Option<String>,
        note: Option<String>,
    },
    DeletePlayer {
        player_id: String,
        display_name: String,
    },
    BindAccount {
        player_id: String,
        puuid: String,
        platform_id: String,
        game_name: String,
        tag_line: String,
        is_primary: bool,
    },
    UnbindAccount {
        puuid: String,
        player_id: String,
    },
    LookupSummonerByName {
        target: LookupTarget,
        seq: u64,
        query: String,
    },
    AdminV2(crate::admin_v2::Request),
    RequestIcon {
        icon_gen: u64,
        key: String,
    },
    RetryIcons {
        icon_gen: u64,
        keys: Vec<String>,
    },
    ClearIconCache {
        icon_gen: u64,
    },
    /// 更新后台持有的自动检查更新与 GitHub 加速配置。
    UpdateMirrorConfig {
        auto_check_update: bool,
        github_mirror: GithubMirrorPreset,
        github_mirror_custom_url: String,
    },
    /// 检查 GitHub Release 最新版本。
    CheckForUpdate {
        manual: bool,
    },
    /// 用户手动确认后下载、校验并启动安装包更新。
    StartUpdateInstall {
        release: ReleaseInfo,
    },
    /// UI 启动安装脚本失败或拒绝接管时释放更新互斥锁。
    ReleaseUpdateLock {
        task_id: u64,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_enrollment_feedback_does_not_move_to_another_match() {
        let mut record = RecordViewState::default();
        record.reset_detail(Some(DetailSource::Personal));
        record.detail_target = Some(("CN".into(), 2));
        let session = record.detail_session_id;
        record.detail_req_id += 1; // 后台同步重载同一局。
        record.apply_detail_feedback(session, false, "本局".into());
        assert_eq!(record.detail_feedback, Some((false, "本局".into())));
        record.close_personal_detail();
        assert!(record.detail_target.is_none());
        record.reset_detail(Some(DetailSource::Personal));
        record.detail_target = Some(("CN".into(), 3));
        record.apply_detail_feedback(session, true, "旧对局".into());
        assert!(record.detail_feedback.is_none());
    }

    #[test]
    fn default_player_reselection_keeps_postgame_and_custom_detail_feedback() {
        for source in [DetailSource::Postgame, DetailSource::CustomMatches] {
            let mut record = RecordViewState::default();
            record.reset_detail(Some(source));
            record.detail_target = Some(("CN".into(), 7));
            let session = record.detail_session_id;
            record.close_personal_detail();
            record.detail_req_id += 1;
            record.apply_detail_feedback(session, true, "已入册".into());
            assert_eq!(record.detail_target, Some(("CN".into(), 7)));
            assert_eq!(record.detail_feedback, Some((true, "已入册".into())));
            record.reset_detail(None);
            record.apply_detail_feedback(session, true, "过期反馈".into());
            assert!(record.detail_feedback.is_none());
        }
    }

    #[test]
    fn login_requires_a_connected_valid_account() {
        let mut lcu = LcuStatus {
            connected: true,
            summoner: Some(SummonerSnapshot::default()),
            ..Default::default()
        };
        assert!(lcu.logged_in().is_none());
        lcu.summoner.as_mut().unwrap().puuid = "synthetic".into();
        assert!(lcu.logged_in().is_some());
        lcu.connected = false;
        assert!(lcu.logged_in().is_none());
    }

    fn live_room() -> RoomViewState {
        RoomViewState {
            in_custom_lobby: true,
            live_puuids: (0..10).map(|i| format!("account-{i}")).collect(),
            live_publication: live_roster().publication(),
            live_members: (0..10)
                .map(|i| ResolvedLobbyMember {
                    puuid: format!("account-{i}"),
                    player_id: (i != 0).then(|| format!("player-{i}")),
                    score: 1703,
                    account_label: format!("Person{i}#xx"),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    fn live_roster() -> RosterState {
        RosterState {
            run_id: "run-7".into(),
            rule_version: "rules-2".into(),
            roster_revision: 5,
            ..Default::default()
        }
    }

    #[test]
    fn v2_registration_matches_accounts_across_swaps_but_not_substitutions() {
        let mut room = live_room();
        assert!(room.registration_request("").is_err());
        let req = room.registration_request("CN").unwrap();
        let reg = LobbyRegistration {
            puuids: req.puuids,
            ..Default::default()
        };
        room.live_members.reverse();
        assert!(room.matches_registration(&reg));
        room.live_puuids[0] = "replacement".into();
        assert!(!room.matches_registration(&reg));
        room.live_puuids[0] = room.live_puuids[1].clone();
        assert!(room.registration_request("CN").is_err());
        room.live_puuids[0].clear();
        assert!(room.registration_request("CN").is_err());
        room.live_puuids.pop();
        assert!(room.registration_request("CN").is_err());
    }

    #[test]
    fn v2_balance_request_only_sends_relative_offsets_and_constraints() {
        let mut room = live_room();
        let roster = live_roster();
        room.nudge("account-0".into(), -25);
        room.nudge("player-1".into(), 25);
        room.constraints.locked_blue.push("player-1".into());
        let request = room.balance_request(&roster).unwrap();
        assert_eq!(request.run_id, "run-7");
        assert_eq!(request.roster_revision, roster.roster_revision);
        assert_eq!(request.members[1].puuid, "account-1");
        assert_eq!(request.members[1].tag_line, "xx");
        assert_eq!(request.constraints, room.constraints);
        assert_eq!(request.adjustments["account-0"], -25);
        assert_eq!(request.adjustments["player-1"], 25);
        assert_eq!(room.effective_score(&room.live_members[1]), 1728);
        assert_eq!(room.live_members[1].score, 1703);
        let payload = serde_json::to_value(request).unwrap();
        assert_eq!(payload["rosterRevision"], 5);
        let member = &payload["members"][1];
        assert!(member.get("score").is_none() && member.get("mu").is_none());
        room.nudge("player-1".into(), -25);
        assert!(!room.score_overrides.contains_key("player-1"));
    }

    #[test]
    fn v2_mismatched_runs_offline_snapshots_and_superseded_requests_are_rejected() {
        let mut room = live_room();
        let mut roster = live_roster();
        roster.run_id = "run-8".into();
        assert!(!roster.matches_publication("", "rules-2", 5));
        assert!(!roster.matches_publication("run-7", "rules-2", 5));
        assert!(room.balance_request(&roster).is_err());
        roster.run_id = "run-7".into();
        roster.roster_revision += 1;
        assert!(room.balance_request(&roster).is_err());
        roster = live_roster();
        roster.from_offline_cache = true;
        assert!(!roster.matches_publication("run-7", "rules-2", 5));
        assert!(room.balance_request(&roster).is_err());
        room.balancing = true;
        let id = room.balance_req_id;
        assert!(room.accepts_balance(id));
        room.invalidate_plans();
        room.balancing = true;
        assert!(!room.accepts_balance(id));
    }

    #[test]
    fn score_nudges_stop_at_both_limits_and_never_change_official_score() {
        let mut room = live_room();
        for (key, step) in [("account-0", -25), ("player-1", 25)] {
            for _ in 0..40 {
                assert!(room.nudge(key.into(), step));
            }
            assert!(!room.nudge(key.into(), step));
            assert!(!room.nudge(key.into(), 5));
            assert_eq!(room.score_adjustment(key), step * 40);
        }
        let req = room.balance_request(&live_roster()).unwrap();
        assert_eq!(req.adjustments["account-0"], -1000);
        assert_eq!(req.adjustments["player-1"], 1000);
        assert_eq!(room.effective_score(&room.live_members[1]), 2703);
        assert_eq!(room.live_members[1].score, 1703);
        assert!(room.nudge("player-1".into(), -25));
        assert_eq!(room.score_adjustment("player-1"), 975);
        for invalid in [1001, 7] {
            room.score_overrides.insert("player-1".into(), invalid);
            assert!(room.balance_request(&live_roster()).is_err());
        }
    }

    #[test]
    fn registration_acknowledgement_respects_state_expiry_and_latest_lineup() {
        let mut room = live_room();
        let req = room.registration_request(" cn ").unwrap();
        assert_eq!(req.platform_id, "CN");
        let reg = LobbyRegistration {
            id: "registration-1".into(),
            platform_id: req.platform_id,
            puuids: req.puuids,
            expires_at: 100,
            state: "open".into(),
            ..Default::default()
        };
        let acknowledged = |registration| RegistrationUpdate::Registered {
            registration,
            lineup_verified: true,
        };
        room.apply_registration(acknowledged(reg.clone()), "cn", 99);
        assert!(room.matches_registration(room.active_registration(99).unwrap()));
        assert!(room.registration_feedback.is_none());
        // 切换批次只清理评分数据，阵容仍可登记。
        room.clear_live_scores();
        assert!(room.registration_request("CN").is_ok());
        room.live_puuids[0] = "replacement".into();
        assert!(!room.matches_registration(room.active_registration(99).unwrap()));
        assert!(room.active_registration(100).is_none());
        assert!(room.expire_registration(100));
        assert!(room
            .registration_feedback
            .as_deref()
            .unwrap()
            .contains("有效期"));
        room.apply_registration(acknowledged(reg.clone()), "CN", 101);
        assert!(
            room.active_registration(101).is_none(),
            "迟到的成功响应也已过期"
        );
        room.apply_registration(
            acknowledged(LobbyRegistration {
                state: "matched".into(),
                ..reg.clone()
            }),
            "CN",
            99,
        );
        assert!(room.active_registration(99).is_none());
        room.apply_registration(acknowledged(reg), "CN", 99);
        assert!(room
            .registration_feedback
            .as_deref()
            .unwrap()
            .contains("未能确认"));
        room.apply_registration(RegistrationUpdate::NoLongerOpen("network".into()), "CN", 99);
        assert!(room.active_registration(99).is_none());
        assert_eq!(room.registration_to_poll(), Some("registration-1"));
        assert!(room
            .registration_feedback
            .as_deref()
            .unwrap()
            .contains("未执行取消"));
    }

    #[test]
    fn registration_status_tracks_expiry_and_terminal_states_without_reusing_old_updates() {
        let mut room = live_room();
        let reg = LobbyRegistration {
            id: "reg-current".into(),
            platform_id: "CN".into(),
            puuids: room.live_puuids.clone(),
            state: "open".into(),
            expires_at: 100,
            ..Default::default()
        };
        room.registration = Some(reg.clone());
        room.registration_req_id = 7;
        assert!(room.accepts_registration_status(7, "reg-current"));
        assert!(!room.accepts_registration_status(6, "reg-current"));
        assert!(!room.accepts_registration_status(7, "reg-old"));
        room.registration_pending = true;
        assert!(!room.accepts_registration_status(7, "reg-current"));
        room.registration_pending = false;

        room.apply_registration_status("reg-current", Err("network".into()), 99);
        assert_eq!(room.registration_status_error.as_deref(), Some("network"));
        assert!(room.active_registration(99).is_some());
        room.apply_registration_status(
            "reg-current",
            Ok(Some(LobbyRegistration {
                id: "reg-old".into(),
                ..reg.clone()
            })),
            99,
        );
        assert!(room.registration_status_error.is_some());
        assert_eq!(room.registration_to_poll(), Some("reg-current"));
        assert!(room.expire_registration(100));
        assert!(room.accepts_registration_status(7, "reg-current"));
        room.apply_registration_status("reg-current", Ok(Some(reg.clone())), 100);
        assert!(room.active_registration(100).is_none());
        assert!(room.registration_status_error.is_none());

        for (status, hint) in [
            ("cancelled", "已取消"),
            ("ambiguous", "匹配不唯一"),
            ("matched", "#42"),
        ] {
            room.registration = Some(reg.clone());
            room.apply_registration_status(
                "reg-current",
                Ok(Some(LobbyRegistration {
                    state: status.into(),
                    game_id: Some(42),
                    ..reg.clone()
                })),
                101,
            );
            assert!(room.active_registration(101).is_none());
            assert!(room.registration_to_poll().is_none());
            assert!(room
                .registration_feedback
                .as_deref()
                .unwrap()
                .contains(hint));
        }
        room.registration = Some(reg);
        room.apply_registration_status("reg-current", Ok(None), 101);
        assert!(room.registration.is_none());
        assert!(room
            .registration_feedback
            .as_deref()
            .unwrap()
            .contains("找不到"));
        room.reset_registration();
        assert!(!room.accepts_registration_status(7, "reg-current"));
    }

    #[test]
    fn publication_requires_matching_run_rule_and_roster_revision() {
        let roster = live_roster();
        assert!(roster.matches_publication("run-7", "rules-2", 5));
        assert!(!roster.matches_publication("run-8", "rules-2", 5));
        assert!(!roster.matches_publication("run-7", "rules-1", 5));
        assert!(!roster.matches_publication("run-7", "rules-2", 6));
    }

    #[test]
    fn v2_manual_mode_uses_primary_account_or_unbound_player_id_and_cannot_register() {
        let mut room = live_room();
        room.mode = RoomMode::Manual;
        room.selected_offline_ids = vec!["first".into(), "second".into()];
        let mut roster = RosterState {
            run_id: "run-7".into(),
            players: vec![
                PlayerProfile {
                    id: "first".into(),
                    accounts: vec![
                        zhenxin_core::PlayerAccount {
                            puuid: "alt".into(),
                            ..Default::default()
                        },
                        zhenxin_core::PlayerAccount {
                            puuid: "main".into(),
                            is_primary: true,
                            ..Default::default()
                        },
                    ],
                    ..Default::default()
                },
                PlayerProfile {
                    id: "second".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let request = room.balance_request(&roster).unwrap();
        assert_eq!(request.members[0].puuid, "main");
        assert_eq!(request.members[1].puuid, "second");
        assert!(room.registration_request("CN").is_err());
        roster.from_offline_cache = true;
        assert!(room.balance_request(&roster).is_err());
    }

    #[test]
    fn old_cache_clears_account_tags_and_aliases_mark_only_their_owner() {
        let player = PlayerProfile {
            accounts: vec![zhenxin_core::PlayerAccount {
                puuid: "alt".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut roster = RosterState::default();
        roster.apply_response(
            RosterResponse {
                client_puuids: vec!["alt".into()],
                ..Default::default()
            },
            false,
        );
        assert!(crate::views::roster::has_client(
            &player,
            &roster.client_puuids
        ));
        assert!(!crate::views::roster::has_client(
            &PlayerProfile::default(),
            &roster.client_puuids
        ));
        let mut old = serde_json::to_value(RosterResponse::default()).unwrap();
        old.as_object_mut().unwrap().remove("clientPuuids");
        roster.apply_response(serde_json::from_value(old).unwrap(), true);
        assert!(roster.client_puuids.is_empty());
    }

    #[test]
    fn record_rated_only_defaults_true_and_roster_syncs_pending_puuids() {
        let record_state = RecordViewState::default();
        assert!(record_state.rated_only);

        let mut roster = RosterState::default();
        roster.apply_response(
            RosterResponse {
                pending_puuids: vec!["pending-a".into(), "pending-b".into()],
                ..Default::default()
            },
            false,
        );
        assert!(roster.pending_puuids.contains("pending-a"));
        assert!(roster.pending_puuids.contains("pending-b"));
        assert_eq!(roster.pending_puuids.len(), 2);

        roster.apply_response(RosterResponse::default(), false);
        assert!(roster.pending_puuids.is_empty());
    }

    #[test]
    fn rating_status_keeps_unpublished_work_separate_and_waits_for_new_roster() {
        let task = AutoRecalculation {
            task_id: "task".into(),
            status: "running".into(),
            ..Default::default()
        };
        let snapshot = RosterResponse {
            run_id: "old".into(),
            rule_version: "rating-v2.1".into(),
            roster_revision: 4,
            auto_recalculation: Some(task.clone()),
            recalculating_puuids: vec!["auto".into()],
            pending_puuids: vec!["manual".into()],
            ..Default::default()
        };
        let mut roster = RosterState::default();
        roster.apply_response(snapshot.clone(), false);
        assert_eq!(
            roster.enrollment_status("auto"),
            Some(RatingWork::Recalculating)
        );
        assert_eq!(
            roster.enrollment_status("manual"),
            Some(RatingWork::AwaitingPublication)
        );
        let failed = RatingStatusResponse {
            run_id: "old".into(),
            roster_revision: 4,
            auto_recalculation: AutoRecalculation {
                status: "failed".into(),
                ..task
            },
        };
        assert!(roster.apply_rating_status(failed.clone()));
        assert!(!roster.apply_rating_status(failed.clone()));
        assert_eq!(roster.enrollment_status("auto"), Some(RatingWork::Failed));
        assert!(roster.matches_publication("old", "rating-v2.1", 4));
        let published = RatingStatusResponse {
            run_id: "new".into(),
            roster_revision: 5,
            auto_recalculation: AutoRecalculation {
                status: "idle".into(),
                ..Default::default()
            },
        };
        assert!(roster.apply_rating_status(published.clone()));
        assert!(!roster.apply_rating_status(failed));
        roster.apply_response(snapshot.clone(), false);
        assert!(roster.awaiting_rating_publication());
        assert!(!roster.matches_publication("old", "rating-v2.1", 4));
        assert!(roster.publication().is_none());
        roster.apply_response(
            RosterResponse {
                run_id: published.run_id,
                roster_revision: published.roster_revision,
                auto_recalculation: Some(published.auto_recalculation),
                recalculating_puuids: vec![],
                ..snapshot
            },
            false,
        );
        assert!(roster.matches_publication("new", "rating-v2.1", 5));
        assert_eq!(roster.enrollment_status("auto"), None);
        assert_eq!(
            roster.enrollment_status("manual"),
            Some(RatingWork::AwaitingPublication)
        );
    }

    #[test]
    fn match_queue_uses_live_state_only_for_the_same_task() {
        let queued = AutoRecalculation {
            task_id: "a".into(),
            status: "queued".into(),
            ..Default::default()
        };
        let mut failed = AutoRecalculation {
            task_id: "b".into(),
            status: "failed".into(),
            ..Default::default()
        };
        assert_eq!(RatingWork::for_match(None, Some(&failed), false), None);
        assert_eq!(
            RatingWork::for_match(None, Some(&failed), true),
            Some(RatingWork::AwaitingPublication)
        );
        assert_eq!(
            RatingWork::for_match(Some(&queued), Some(&failed), false),
            Some(RatingWork::Recalculating)
        );
        failed.task_id = "a".into();
        assert_eq!(
            RatingWork::for_match(Some(&queued), Some(&failed), false),
            Some(RatingWork::Failed)
        );
    }

    #[test]
    fn manual_publish_receipt_invalidates_legacy_views_until_new_roster() {
        let old = RosterResponse {
            run_id: "old".into(),
            rule_version: "rating-v2.1".into(),
            roster_revision: 7,
            ..Default::default()
        };
        let mut roster = RosterState::default();
        roster.apply_response(old.clone(), false);
        assert!(!roster.supports_auto_recalculation());
        roster.expected_run = Some("published".into());
        roster.apply_response(old.clone(), false);
        assert!(!roster.matches_publication("old", "rating-v2.1", 7));
        roster.apply_response(
            RosterResponse {
                run_id: "published".into(),
                roster_revision: 8,
                ..old
            },
            false,
        );
        assert!(roster.matches_publication("published", "rating-v2.1", 8));
    }
}
