//! ZhenxinHex 桌面客户端核心状态定义。
//!
//! 集中管理导航视图、服务端连接与权限角色、LCU 状态、同步进度、战绩详情、
//! 排行榜及房间分队所需的内存状态，由后台 Tokio 线程通过通道单向更新。

use crate::config::GithubMirrorPreset;
use std::collections::{HashMap, HashSet};
use zhenxin_core::{
    AuthRole, BalanceConstraints, MatchDetailResponse, PlayerProfile, PlayerRecordResponse,
    ResolvedLobbyMember, RosterResponse, ScoringConfig, TeamPlan,
};

/// 融合顶栏主导航页面。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NavTab {
    #[default]
    Record,
    Roster,
    Room,
    Admin,
    Settings,
}

impl NavTab {
    pub fn label(self) -> &'static str {
        match self {
            Self::Record => "战绩",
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
    pub champion_id: Option<i32>,
    pub page: usize,
    pub page_size: usize,
}

/// 操作反馈的目标作用域，避免异步结果路由到无关页面。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FeedbackScope {
    #[default]
    Global,
    RecordDetail,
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
    pub record_req_id: u64,
    pub pending_record_query: Option<RecordQueryKey>,
    pub loaded_record_query: Option<RecordQueryKey>,
    /// 统计窗口：20 / 50 / 100 / 0（全部）。
    pub sample_limit: usize,
    pub champion_filter: Option<i32>,
    pub page: usize,
    pub page_size: usize,
    pub selected_match: Option<MatchDetailResponse>,
    pub detail_req_id: u64,
    pub detail_anim_seq: u64,
    pub detail_target: Option<(String, i64)>,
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
            selected_player_id: None,
            record: None,
            record_req_id: 0,
            pending_record_query: None,
            loaded_record_query: None,
            sample_limit: 20,
            champion_filter: None,
            page: 1,
            page_size: 15,
            selected_match: None,
            detail_req_id: 0,
            detail_anim_seq: 0,
            detail_target: None,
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

/// 分组页模式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RoomMode {
    #[default]
    Live,
    Offline,
}

/// 房间识别与房间分队状态。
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
    pub resolve_req_id: u64,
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
    ServerStatusUpdated {
        config_gen: u64,
        probe_seq: u64,
        status: ServerStatus,
    },
    AdminStatusUpdated {
        config_gen: u64,
        status: AdminAuthStatus,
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
    RosterError {
        config_gen: u64,
        error: String,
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
    MatchOverridden {
        config_gen: u64,
        req_id: u64,
        platform_id: String,
        game_id: i64,
        result: Box<Result<MatchDetailResponse, String>>,
    },
    LobbyResolved {
        config_gen: u64,
        req_id: u64,
        in_custom_lobby: bool,
        members: Vec<ResolvedLobbyMember>,
        display_base: i32,
        error: Option<String>,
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
    ReloadConfig {
        config_gen: u64,
        server_url: String,
        token: String,
        admin_token: String,
        auto_sync: bool,
        auto_enroll_self: bool,
        uploader_name: String,
    },
    /// 更新不涉及端点/令牌切换的同步与上传偏好（不递增 `config_gen`）。
    UpdateSyncPreferences {
        auto_sync: bool,
        auto_enroll_self: bool,
        uploader_name: String,
    },
    TestServerConnection,
    VerifyAdminKey,
    RefreshRoster,
    SyncSelfMatches,
    SyncRosterMatches,
    LoadFriends,
    AutoEnrollSelf {
        scope: FeedbackScope,
        display_name: String,
        puuid: String,
        platform_id: String,
        game_name: String,
        tag_line: String,
    },
    LoadPlayerRecord {
        config_gen: u64,
        req_id: u64,
        id: String,
        champion_id: Option<i32>,
        page: usize,
        page_size: usize,
    },
    LoadMatchDetail {
        config_gen: u64,
        req_id: u64,
        platform_id: String,
        game_id: i64,
    },
    ResolveLiveLobby,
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
        #[allow(dead_code)]
        player_id: String,
    },
    LookupSummonerByName {
        target: LookupTarget,
        seq: u64,
        query: String,
    },
    UpdateScoringConfig {
        config: ScoringConfig,
    },
    RecomputeRatings,
    OverrideMatch {
        config_gen: u64,
        req_id: u64,
        platform_id: String,
        game_id: i64,
        manual_override: Option<bool>,
    },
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
