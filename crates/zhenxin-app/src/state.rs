//! ZhenxinHex 桌面客户端核心状态定义。
//!
//! 集中管理导航视图、服务端连接与权限角色、LCU 状态、同步进度、战绩详情、
//! 名单排行榜及房间均衡分组所需的内存状态，由后台 Tokio 线程通过通道单向更新。

use std::collections::{HashMap, HashSet};
use zhenxin_core::{
    AuthRole, BalanceConstraints, MatchDetailResponse, PlayerProfile, PlayerRecordResponse,
    ResolvedLobbyMember, RosterResponse, ScoringConfig, TeamPlan,
};

/// 左侧导航栏主页面。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NavTab {
    #[default]
    Record,
    Roster,
    Room,
    Settings,
}

impl NavTab {
    pub fn label(self) -> &'static str {
        match self {
            Self::Record => "战绩",
            Self::Roster => "名单榜",
            Self::Room => "分组",
            Self::Settings => "设置",
        }
    }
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
    pub role: Option<AuthRole>,
    pub version: Option<String>,
    pub error: Option<String>,
    #[allow(dead_code)]
    pub last_checked_at: Option<i64>,
}

impl ServerStatus {
    pub fn is_admin(&self) -> bool {
        matches!(self.role, Some(AuthRole::Admin))
    }

    pub fn role_label(&self) -> &'static str {
        match self.role {
            Some(AuthRole::Admin) => "Admin",
            Some(AuthRole::Member) => "Member",
            None => "未认证",
        }
    }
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
}

/// 名单排行榜快照（支持离线本地缓存）。
#[derive(Clone, Debug, Default)]
pub struct RosterState {
    pub config: ScoringConfig,
    pub players: Vec<PlayerProfile>,
    pub total_matches: usize,
    pub valid_matches: usize,
    #[allow(dead_code)]
    pub updated_at: i64,
    pub from_offline_cache: bool,
    pub loading: bool,
    pub error: Option<String>,
}

impl RosterState {
    pub fn apply_response(&mut self, resp: RosterResponse, from_cache: bool) {
        self.config = resp.config;
        self.players = resp.players;
        self.total_matches = resp.total_matches;
        self.valid_matches = resp.valid_matches;
        self.updated_at = resp.updated_at;
        self.from_offline_cache = from_cache;
        self.loading = false;
        self.error = None;
    }
}

/// 战绩页状态。
#[derive(Clone, Debug)]
pub struct RecordViewState {
    pub selected_player_id: Option<String>,
    pub record: Option<PlayerRecordResponse>,
    /// 统计窗口：20 / 50 / 100 / 0（全部）。
    pub sample_limit: usize,
    pub champion_filter: Option<i32>,
    pub page: usize,
    pub page_size: usize,
    pub selected_match: Option<MatchDetailResponse>,
    pub loading_record: bool,
    #[allow(dead_code)]
    pub loading_detail: bool,
    pub error: Option<String>,
}

impl Default for RecordViewState {
    fn default() -> Self {
        Self {
            selected_player_id: None,
            record: None,
            sample_limit: 20,
            champion_filter: None,
            page: 1,
            page_size: 15,
            selected_match: None,
            loading_record: false,
            loading_detail: false,
            error: None,
        }
    }
}

/// 分组页模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RoomMode {
    #[default]
    Live,
    Offline,
}

/// 房间识别与均衡分组状态。
#[derive(Clone, Debug, Default)]
pub struct RoomViewState {
    pub mode: RoomMode,
    /// 实时 LCU 自定义房间内识别到的玩家列表。
    pub live_members: Vec<ResolvedLobbyMember>,
    /// 离线选人模式勾选的名单 `player.id` 列表。
    pub selected_offline_ids: Vec<String>,
    /// 临时手改分数覆写（键为成员 ID：名单取 `player_id`，新面孔取 `puuid`）。
    pub score_overrides: HashMap<String, i32>,
    pub constraints: BalanceConstraints,
    /// 待配对同队/拆开约束时的当前选中成员 ID。
    pub pending_pair_member: Option<String>,
    pub plans: Vec<TeamPlan>,
    pub current_plan_idx: usize,
    pub resolving: bool,
    pub in_custom_lobby: bool,
    pub error: Option<String>,
    pub notice: Option<String>,
}

impl RoomViewState {
    /// 返回当前生效的分组成员池。
    pub fn active_members(
        &self,
        roster: &[PlayerProfile],
        _base_score: i32,
    ) -> Vec<ResolvedLobbyMember> {
        match self.mode {
            RoomMode::Live => self.live_members.clone(),
            RoomMode::Offline => {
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
                            .find(|a| a.is_primary)
                            .or_else(|| p.accounts.first());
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
        self.score_overrides
            .get(&key)
            .copied()
            .unwrap_or(member.score)
    }
}

/// 后台 Tokio 线程发往 UI 线程的状态更新事件。
#[derive(Clone, Debug)]
pub enum AppEvent {
    LcuUpdated(LcuStatus),
    ServerStatusUpdated(ServerStatus),
    SyncUpdated(SyncStatus),
    RosterUpdated {
        roster: RosterResponse,
        from_offline_cache: bool,
    },
    RosterError(String),
    RecordLoaded(Box<Result<PlayerRecordResponse, String>>),
    MatchDetailLoaded(Result<MatchDetailResponse, String>),
    LobbyResolved {
        in_custom_lobby: bool,
        members: Vec<ResolvedLobbyMember>,
        display_base: i32,
        error: Option<String>,
    },
    ActionFeedback {
        ok: bool,
        message: String,
    },
    /// 管理员新增/绑定账号时通过 LCU 查找到的召唤师信息。
    SummonerLookedUp(Result<SummonerSnapshot, String>),
    /// 异步加载完成的图标 PNG 原始字节（键形如 `champ:1`, `item:3031`, `spell:4`）。
    IconLoaded {
        key: String,
        bytes: std::sync::Arc<[u8]>,
    },
}

/// UI 线程向后台 Tokio 线程发送的命令。
#[derive(Clone, Debug)]
pub enum AppCommand {
    ReloadConfig {
        server_url: String,
        token: String,
        auto_sync: bool,
        uploader_name: String,
    },
    TestServerConnection,
    RefreshRoster,
    SyncSelfMatches,
    SyncRosterMatches,
    LoadPlayerRecord {
        id: String,
        champion_id: Option<i32>,
        page: usize,
        page_size: usize,
    },
    LoadMatchDetail {
        platform_id: String,
        game_id: i64,
    },
    ResolveLiveLobby,
    CreatePlayer {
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
        #[allow(dead_code)]
        player_id: String,
    },
    LookupSummonerByName {
        query: String,
    },
    UpdateScoringConfig {
        config: ScoringConfig,
    },
    RecomputeRatings,
    OverrideMatch {
        platform_id: String,
        game_id: i64,
        manual_override: Option<bool>,
    },
    RequestIcon {
        key: String,
    },
}
