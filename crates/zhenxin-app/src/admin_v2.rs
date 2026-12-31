//! 服务端评分管理：请求按配置代际和序号隔离，候选批次须先预览再发布。

use crate::api::{ApiError, ServerClient};
use crate::state::{sanitize_riot_query, AppCommand, LookupTarget, NavTab};
use crate::theme::{DensityMetrics, Palette};
use crate::views::admin;
use crate::ZhenxinApp;
use gpui::component::input::InputState;
use gpui::{App, AppContext as _, Context, Div, Entity, Window};
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use zhenxin_core::{
    is_v3, rule_algorithm, AuditEntry, GuestSummary, MatchDetailResponse, RatingAlgorithm,
    RatingRuleVersion, RatingRun, RatingStatusResponse, ReviewItem, RunDiff, ScoringConfig,
    RATING_PROTOCOL, SEASON_PROTOCOL,
};

pub(crate) mod seasons;
use seasons::{Projection, SeasonChange, SeasonData, SeasonTarget};

const API: &str = "/api/v2/admin";
// 管理员凭据可以单独更换，不一定会递增 config_gen。重建视图后也不能复用旧请求号。
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tab {
    Runs,
    Rules,
    Seasons,
    Reviews,
    Guests,
    Players,
    Audit,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Game(pub String, pub i64);

impl Game {
    fn parse(platform: &str, game: &str) -> Result<Self, String> {
        let platform = platform.trim().to_ascii_uppercase();
        if platform.is_empty()
            || platform.len() > 32
            || !platform
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        {
            return Err("请输入正确的大区代码，例如 HN1 或 CN".into());
        }
        let game = game
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|n| *n > 0)
            .ok_or("对局 ID 须为正整数")?;
        Ok(Self(platform, game))
    }

    fn path(&self) -> String {
        format!("{API}/matches/{}/{}", urlencoding::encode(&self.0), self.1)
    }

    fn matches(&self, detail: &MatchDetailResponse) -> bool {
        let m = &detail.match_data;
        self.1 == m.game_id && self.0.eq_ignore_ascii_case(&m.platform_id)
    }
}

pub(crate) fn unique_slot(detail: &MatchDetailResponse, slot: i32) -> bool {
    slot > 0
        && detail
            .match_data
            .participants
            .iter()
            .filter(|p| p.participant_id == slot)
            .count()
            == 1
}

pub(crate) fn has_reason(detail: &MatchDetailResponse, code: &str) -> bool {
    detail.decision.reason_codes.iter().any(|c| c == code)
}

#[derive(Clone, Debug)]
struct DecisionBase {
    run_id: String,
    roster_revision: i64,
    review_revision: i64,
}

impl DecisionBase {
    fn from_detail(supported: bool, detail: &MatchDetailResponse) -> Option<Self> {
        supported.then_some(())?;
        Some(Self {
            run_id: detail.run_id.clone(),
            roster_revision: detail.roster_revision,
            review_revision: detail.review_revision?,
        })
    }
}

fn decision_body(
    decision: Option<bool>,
    reason: &str,
    base: Option<&DecisionBase>,
) -> serde_json::Value {
    match base {
        Some(base) => json!({
            "manualOverride": decision, "reason": reason, "autoApply": true,
            "runId": base.run_id, "rosterRevision": base.roster_revision,
            "reviewRevision": base.review_revision,
        }),
        None => json!({"manualOverride": decision, "reason": reason}),
    }
}

pub(crate) fn stable_guest_puuid(id: &str) -> Option<&str> {
    let puuid = id.strip_prefix("guest:")?;
    (!puuid.is_empty() && !puuid.contains(':')).then_some(puuid)
}

#[derive(Clone, Debug)]
enum Op {
    List(Tab),
    Match(Game),
    Decision(Game, Option<bool>, String, Option<DecisionBase>),
    RetryRating(String),
    Identity(Game, i32, Option<String>, String),
    PrepareV3,
    Start(Option<ScoringConfig>, String),
    StartV3(ScoringConfig, String),
    Inspect(String),
    Diff(String),
    Publish(String, String, String, bool),
    Rollback(String, RatingAlgorithm, String, bool),
    SeasonProjection(SeasonTarget),
    SeasonChange(SeasonChange, String),
}

impl Op {
    fn writes(&self) -> bool {
        !matches!(
            self,
            Self::List(_)
                | Self::Match(_)
                | Self::PrepareV3
                | Self::Inspect(_)
                | Self::Diff(_)
                | Self::SeasonProjection(_)
        )
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Request {
    gen: u64,
    auth_id: u64,
    id: u64,
    op: Op,
}

#[derive(Clone, Debug)]
pub(crate) struct Response {
    gen: u64,
    auth_id: u64,
    id: u64,
    result: Result<Reply, ApiError>,
}

#[derive(Clone, Debug)]
enum Reply {
    Runs(Vec<RatingRun>),
    Rules(Vec<RatingRuleVersion>),
    Reviews(Vec<ReviewItem>),
    Guests(Vec<GuestSummary>),
    Audit(Vec<AuditEntry>),
    Match(Box<MatchDetailResponse>),
    Staged(Game, String),
    DecisionQueued(Game, String, RatingStatusResponse),
    RatingRetried(RatingStatusResponse),
    PreparedV3(ScoringConfig),
    Run(Box<RatingRun>),
    Diff(String, RunDiff),
    Published(Box<RatingRun>),
    Seasons(SeasonData),
    SeasonProjection(Projection),
}

async fn get<T: DeserializeOwned>(client: &ServerClient, path: &str) -> Result<T, ApiError> {
    client
        .request_json::<T, ()>(Method::GET, &format!("{API}/{path}"), None, true)
        .await
}

fn run_path(id: &str) -> String {
    format!("rating-runs/{}", urlencoding::encode(id))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IdentityRequest {
    subject_id: Option<String>,
    reason: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IdentityReceipt {
    pending_review: bool,
}

impl IdentityReceipt {
    fn confirm(self) -> Result<(), ApiError> {
        if !self.pending_review {
            return Err(ApiError::other("未确认待发布身份，请刷新对局核实"));
        }
        Ok(())
    }
}

fn parent(run: &RatingRun) -> Option<&str> {
    run.parent_id
        .as_deref()
        .filter(|id| !id.is_empty() && *id != run.id)
}

fn candidate_reply(
    run: RatingRun,
    target: Option<&str>,
    expected: Option<RatingAlgorithm>,
) -> Result<Reply, ApiError> {
    let algorithm = rule_algorithm(&run.rule_version);
    if run.id.is_empty()
        || target == Some(run.id.as_str())
        || parent(&run).is_none()
        || algorithm.is_none()
        || expected.is_some_and(|expected| algorithm != Some(expected))
        || run.active
        || !matches!(
            run.status.as_str(),
            "queued" | "running" | "ready" | "failed" | "stale"
        )
    {
        return Err(ApiError::other("未确认候选批次，请刷新批次列表核实"));
    }
    Ok(Reply::Run(Box::new(run)))
}

fn rating_body(reason: &str, config: Option<&ScoringConfig>, seasons: bool) -> serde_json::Value {
    let mut body = json!({"reason": reason, "ratingProtocol": RATING_PROTOCOL});
    if let Some(config) = config {
        body["config"] = json!(config);
    }
    if seasons {
        body["seasonProtocol"] = json!(SEASON_PROTOCOL);
    }
    body
}

async fn official_seasons_enabled(client: &ServerClient) -> Result<bool, ApiError> {
    // 正式名单旧版也支持；不能用离线名单决定写入协议，也不必探测赛季端点。
    Ok(!client.get_roster().await?.seasons.is_empty())
}

const V3_DURATION_HINT: &str = "无法确认生效规则的最短时长，请在“评分规则”中核对草稿后试算";

#[derive(Deserialize)]
struct RuleDuration {
    id: String,
    active: bool,
    config: Option<DurationConfig>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DurationConfig {
    // 不能用 ScoringConfig 的反序列化默认值代替缺失的生效参数。
    min_duration_secs: Option<i32>,
}

fn inherited_v3_rule(rules: &[RuleDuration]) -> Result<ScoringConfig, ApiError> {
    let unavailable = || ApiError::other(V3_DURATION_HINT);
    let mut active = rules.iter().filter(|rule| rule.active);
    let rule = active.next().ok_or_else(unavailable)?;
    if active.next().is_some() || (rule.id != "rating-v1" && rule_algorithm(&rule.id).is_none()) {
        return Err(unavailable());
    }
    let duration = rule
        .config
        .as_ref()
        .and_then(|cfg| cfg.min_duration_secs)
        .ok_or_else(unavailable)?;
    let default = ScoringConfig::v3();
    let config = ScoringConfig {
        min_duration_secs: duration.max(default.min_duration_secs),
        ..default
    };
    config.validate().map_err(|_| unavailable())?;
    Ok(config)
}

async fn read_v3_rule(client: &ServerClient) -> Result<ScoringConfig, ApiError> {
    let rules: Vec<RuleDuration> = get(client, "rating-rules").await.map_err(|mut err| {
        err.message = format!("{V3_DURATION_HINT}：{}", err.message);
        err
    })?;
    inherited_v3_rule(&rules)
}

async fn start_rating_run(
    client: &ServerClient,
    config: Option<&ScoringConfig>,
    reason: &str,
) -> Result<Reply, ApiError> {
    let seasons = official_seasons_enabled(client).await?;
    candidate_reply(
        client
            .request_json(
                Method::POST,
                &format!("{API}/rating-runs"),
                Some(&rating_body(reason, config, seasons)),
                true,
            )
            .await?,
        None,
        config.map(|cfg| cfg.algorithm),
    )
}

fn validate_staged_decision(game: &Game, detail: &MatchDetailResponse) -> Result<(), ApiError> {
    if !game.matches(detail)
        || detail.auto_recalculation.is_some()
        || !has_reason(detail, "PENDING_HISTORY")
    {
        return Err(ApiError::other("未确认待发布判定，请刷新对局核实"));
    }
    Ok(())
}

async fn request(client: &ServerClient, op: Op) -> Result<Reply, ApiError> {
    Ok(match op {
        Op::List(tab) => match tab {
            Tab::Reviews => Reply::Reviews(get(client, "reviews").await?),
            Tab::Guests => Reply::Guests(get(client, "guests").await?),
            Tab::Audit => Reply::Audit(get(client, "audit").await?),
            Tab::Rules => Reply::Rules(get(client, "rating-rules").await?),
            Tab::Runs => Reply::Runs(get(client, "rating-runs").await?),
            Tab::Seasons => Reply::Seasons(seasons::list(client).await?),
            Tab::Players => return Err(ApiError::other("请通过刷新名单获取玩家信息")),
        },
        Op::Match(game) => {
            let detail = client.get_match_detail(&game.0, game.1).await?;
            if !game.matches(&detail) {
                return Err(ApiError::other("返回的对局与请求不一致，请重新载入"));
            }
            Reply::Match(Box::new(detail))
        }
        Op::Decision(game, manual_override, reason, base) => {
            let body = decision_body(manual_override, &reason, base.as_ref());
            let detail: MatchDetailResponse = client
                .request_json(
                    Method::PATCH,
                    &format!("{}/decision", game.path()),
                    Some(&body),
                    true,
                )
                .await?;
            let action = match manual_override {
                Some(true) => "确认内战",
                Some(false) => "排除",
                None => "恢复自动判定",
            };
            let summary = format!("{} / {} · {action}", game.0, game.1);
            if let Some(task) = detail.auto_recalculation.as_ref().filter(|task| {
                base.is_some()
                    && game.matches(&detail)
                    && !task.task_id.is_empty()
                    && (task.is_pending() || task.status == "failed")
            }) {
                Reply::DecisionQueued(
                    game,
                    summary,
                    RatingStatusResponse {
                        run_id: detail.run_id,
                        roster_revision: detail.roster_revision,
                        auto_recalculation: task.clone(),
                    },
                )
            } else {
                // 只有明确确认保存为草稿时才进入手动流程。
                validate_staged_decision(&game, &detail)?;
                Reply::Staged(game, summary)
            }
        }
        Op::RetryRating(task) => {
            let status: RatingStatusResponse = client
                .request_json(
                    Method::POST,
                    &format!("{API}/rating-status/retry"),
                    Some(&json!({"taskId": task})),
                    true,
                )
                .await?;
            if status.auto_recalculation.task_id != task || !status.auto_recalculation.is_pending()
            {
                return Err(ApiError::other("未确认任务已重试，请刷新自动重算状态"));
            }
            Reply::RatingRetried(status)
        }
        Op::Identity(game, slot, subject, reason) => {
            let path = format!("{}/participants/{slot}/identity", game.path());
            let body = IdentityRequest {
                subject_id: subject,
                reason,
            };
            let receipt: IdentityReceipt = client
                .request_json(Method::PUT, &path, Some(&body), true)
                .await?;
            receipt.confirm()?;
            let summary = format!("{} / {} · 修正槽位 {slot} 的身份", game.0, game.1);
            Reply::Staged(game, summary)
        }
        Op::PrepareV3 => Reply::PreparedV3(read_v3_rule(client).await?),
        Op::Start(config, reason) => start_rating_run(client, config.as_ref(), &reason).await?,
        Op::StartV3(config, reason) => {
            if read_v3_rule(client).await? != config {
                return Err(ApiError::other(
                    "生效规则的最短时长已变更，请重新打开 V3 第五版试算核对",
                ));
            }
            start_rating_run(client, Some(&config), &reason).await?
        }
        Op::Inspect(id) => {
            let run: RatingRun = get(client, &run_path(&id)).await?;
            if run.id != id {
                return Err(ApiError::other("返回的批次与请求不一致"));
            }
            Reply::Run(Box::new(run))
        }
        Op::Diff(id) => {
            let diff = get(client, &format!("{}/diff", run_path(&id))).await?;
            Reply::Diff(id, diff)
        }
        Op::Publish(id, rule, reason, candidate_has_seasons) => {
            let seasons = candidate_has_seasons || official_seasons_enabled(client).await?;
            let run: RatingRun = client
                .request_json(
                    Method::POST,
                    &format!("{API}/{}/publish", run_path(&id)),
                    Some(&rating_body(&reason, None, seasons)),
                    true,
                )
                .await?;
            if run.id != id
                || !run.active
                || run.status != "published"
                || run.rule_version != rule
                || rule_algorithm(&run.rule_version).is_none()
            {
                return Err(ApiError::other("未确认发布结果，请刷新批次列表核实"));
            }
            Reply::Published(Box::new(run))
        }
        Op::Rollback(id, algorithm, reason, target_has_seasons) => {
            let path = format!("{API}/{}/rollback", run_path(&id));
            let seasons = target_has_seasons || official_seasons_enabled(client).await?;
            candidate_reply(
                client
                    .request_json(
                        Method::POST,
                        &path,
                        Some(&rating_body(&reason, None, seasons)),
                        true,
                    )
                    .await?,
                Some(&id),
                Some(algorithm),
            )?
        }
        Op::SeasonProjection(target) => {
            Reply::SeasonProjection(seasons::projection(client, target).await?)
        }
        Op::SeasonChange(change, reason) => seasons::submit(client, change, &reason).await?,
    })
}

/// 由现有 Tokio 工作线程派发，不在 GPUI 线程阻塞，也不自动重试写入。
pub(crate) async fn execute(client: Option<ServerClient>, gen: u64, req: Request) -> Response {
    let result = match client {
        Some(client) if req.gen == gen => request(&client, req.op).await,
        _ => Err(ApiError::other("管理员校验或连接已变更，请重新校验")),
    };
    Response {
        gen: req.gen,
        auth_id: req.auth_id,
        id: req.id,
        result,
    }
}

fn current_response(resp: &Response, gen: u64, auth_id: u64, pending: Option<u64>) -> bool {
    resp.gen == gen && resp.auth_id == auth_id && pending == Some(resp.id)
}

fn valid_subject(
    subject: Option<&str>,
    players: &[zhenxin_core::PlayerProfile],
    guests: &[GuestSummary],
) -> bool {
    match subject {
        None | Some("temporary") => true,
        Some(id) if id.starts_with("guest:") => {
            stable_guest_puuid(id).is_some() && guests.iter().any(|guest| guest.subject_id == id)
        }
        Some(id) => !id.is_empty() && players.iter().any(|p| p.id == id),
    }
}

pub(crate) const RULE_LABELS: [&str; 9] = [
    "最短时长（秒）",
    "胜负下限",
    "胜负上限",
    "个人比较尺度",
    "不确定性下限",
    "单局能力限幅",
    "漂移参数 τ",
    "展示基准分",
    "展示比例",
];

pub(crate) fn fields(c: &ScoringConfig) -> [String; 9] {
    [
        c.min_duration_secs.to_string(),
        c.outcome_min.to_string(),
        c.outcome_max.to_string(),
        c.personal_scale.to_string(),
        c.sigma_min.to_string(),
        c.max_delta_mu.to_string(),
        c.tau.to_string(),
        c.display_base.to_string(),
        c.display_scale.to_string(),
    ]
}

fn parse_fields(v: [String; 9], base: &ScoringConfig) -> Result<ScoringConfig, String> {
    let invalid = |i: usize| format!("{}格式无效", RULE_LABELS[i]);
    let min_duration_secs = v[0].trim().parse().map_err(|_| invalid(0))?;
    if base.algorithm == RatingAlgorithm::V3 {
        let config = ScoringConfig {
            min_duration_secs,
            ..ScoringConfig::v3()
        };
        config.validate()?;
        return Ok(config);
    }
    let num = |i: usize| v[i].trim().parse::<f64>().map_err(|_| invalid(i));
    let config = ScoringConfig {
        min_duration_secs,
        outcome_min: num(1)?,
        outcome_max: num(2)?,
        personal_scale: num(3)?,
        sigma_min: num(4)?,
        max_delta_mu: num(5)?,
        tau: num(6)?,
        display_base: v[7].trim().parse().map_err(|_| invalid(7))?,
        display_scale: num(8)?,
        ..base.clone()
    };
    config.validate()?;
    Ok(config)
}

#[derive(Clone)]
pub(crate) enum Change {
    Start(Option<ScoringConfig>),
    StartV3(ScoringConfig),
    Publish(String),
    Rollback(String),
    Season(SeasonChange),
    Decision(Game, Option<bool>),
    Identity(Game, i32, Option<String>, String),
    Unbind(String, String, String),
    Delete(String, String),
}

impl Change {
    pub(crate) fn requires_reason(&self) -> bool {
        !matches!(self, Self::Unbind(..) | Self::Delete(..))
    }
    pub(crate) fn label(&self) -> String {
        match self {
            Self::Start(None) => "按服务端候选规则与待发布变更创建历史试算".into(),
            Self::Start(Some(_)) => "使用以下规则创建历史试算".into(),
            Self::StartV3(_) => "沿用生效规则的最短时长，创建 V3 第五版试算".into(),
            Self::Publish(id) => format!("发布批次 {id}，替换所有成员看到的正式榜"),
            Self::Rollback(id) => format!("以已发布批次 {id} 为目标，创建回退候选"),
            Self::Season(change) => change.label(),
            Self::Decision(Game(p, id), decision) => format!(
                "{p} / {id} · {}",
                match decision {
                    Some(true) => "确认社区内战",
                    Some(false) => "排除计分",
                    None => "恢复自动判定",
                }
            ),
            Self::Identity(Game(p, id), slot, _, name) => {
                format!("{p} / {id} · 槽位 {slot} · {name}")
            }
            Self::Unbind(_, _, name) => format!("解除账号绑定：{name}"),
            Self::Delete(_, name) => format!("删除名单玩家「{name}」及其账号绑定"),
        }
    }
}

#[derive(Clone)]
pub(crate) enum Action {
    Go(Tab),
    Refresh,
    RetryRating(String),
    Verify,
    Page(usize),
    LoadRule(ScoringConfig),
    EditRun,
    PrepareV3,
    PreviewSeason,
    ScheduleSeason,
    CancelSeasonSchedule,
    ProjectSeason,
    Inspect(String),
    Find,
    Open(Game),
    Slot(Game, i32),
    Ask(Change),
    Confirm,
    Cancel,
    Guest(String, String),
    ClearGuest,
    Lookup,
    Select(String),
    Save(String),
    Bind(String, bool),
}

pub(crate) fn editable_rule(rule: &RatingRuleVersion) -> bool {
    rule_algorithm(&rule.id) == Some(rule.config.algorithm) && rule.config.validate().is_ok()
}

#[derive(Default)]
pub(crate) struct Focus {
    pub run: RatingRun,
    pub diff: Option<RunDiff>,
}

impl Focus {
    fn diff_has_seasons(&self) -> bool {
        self.diff
            .as_ref()
            .is_some_and(|diff| !diff.seasons.is_empty())
    }

    fn publish_op(&self, reason: String) -> Op {
        Op::Publish(
            self.run.id.clone(),
            self.run.rule_version.clone(),
            reason,
            self.diff_has_seasons(),
        )
    }

    pub fn pending(&self) -> bool {
        rule_algorithm(&self.run.rule_version).is_some()
            && matches!(self.run.status.as_str(), "queued" | "running")
    }

    pub fn can_preview(&self) -> bool {
        rule_algorithm(&self.run.rule_version).is_some()
            && parent(&self.run).is_some()
            && matches!(self.run.status.as_str(), "ready" | "published")
    }

    fn accept_diff(&mut self, id: &str, diff: RunDiff) {
        if self.run.id == id && self.can_preview() {
            self.diff = Some(diff);
        }
    }

    pub fn publishable(&self, id: &str) -> bool {
        self.can_preview()
            && self.run.id == id
            && self.run.status == "ready"
            && !self.run.active
            && self
                .diff
                .as_ref()
                .is_some_and(|diff| !is_v3(&self.run.rule_version) || diff.v3.is_some())
    }
    pub fn rollback_target(&self, id: &str) -> bool {
        rule_algorithm(&self.run.rule_version).is_some()
            && self.run.id == id
            && self.run.status == "published"
            && !self.run.active
    }
}

pub(crate) struct AdminV2 {
    pub tab: Tab,
    pub page: usize,
    pub rules: Vec<RatingRuleVersion>,
    pub reviews: Vec<ReviewItem>,
    pub runs: Vec<RatingRun>,
    pub runs_loaded: bool,
    pub seasons: SeasonData,
    pub projection: Option<Projection>,
    pub season_start: Entity<InputState>,
    pub season_end: Entity<InputState>,
    pub guests: Vec<GuestSummary>,
    pub audit: Vec<AuditEntry>,
    pub detail: Option<Box<MatchDetailResponse>>,
    detail_target: Option<Game>,
    pub detail_fresh: bool,
    pub slot: Option<i32>,
    pub focus: Option<Focus>,
    pub confirm: Option<Change>,
    pub reason: Entity<InputState>,
    pub platform: Entity<InputState>,
    pub game: Entity<InputState>,
    pub inputs: [Entity<InputState>; 9],
    base: ScoringConfig,
    pub expected_guest: Option<String>,
    auth_id: u64,
    session_id: u64,
    started: bool,
    last_id: u64,
    pub loading: bool,
    pub submitting: bool,
}

fn set(input: &Entity<InputState>, value: impl Into<String>, window: &mut Window, cx: &mut App) {
    input.update(cx, |s, cx| s.set_value(value.into(), window, cx));
}

impl AdminV2 {
    pub(crate) fn draft_algorithm(&self) -> RatingAlgorithm {
        self.base.algorithm
    }

    pub(crate) fn new(window: &mut Window, cx: &mut Context<ZhenxinApp>) -> Self {
        let mut input =
            |hint: &'static str| cx.new(|cx| InputState::new(window, cx).placeholder(hint));
        Self {
            tab: Tab::Runs,
            page: 0,
            rules: vec![],
            reviews: vec![],
            runs: vec![],
            runs_loaded: false,
            seasons: SeasonData::Unknown,
            projection: None,
            season_start: input("YYYY-MM-DD HH:MM"),
            season_end: input("YYYY-MM-DD HH:MM"),
            guests: vec![],
            audit: vec![],
            detail: None,
            detail_target: None,
            detail_fresh: false,
            slot: None,
            focus: None,
            confirm: None,
            reason: input("填写操作原因（必填，最多 500 字）"),
            platform: input("如 HN1"),
            game: input("对局 ID"),
            inputs: RULE_LABELS.map(input),
            base: ScoringConfig::default(),
            expected_guest: None,
            auth_id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            session_id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            started: false,
            last_id: 0,
            loading: false,
            submitting: false,
        }
    }

    fn load_rule(&mut self, cfg: ScoringConfig, window: &mut Window, cx: &mut App) {
        for (input, value) in self.inputs.iter().zip(fields(&cfg)) {
            set(input, value, window, cx);
        }
        self.base = cfg;
    }

    fn select_tab(&mut self, tab: Tab) {
        self.session_id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        self.started = true;
        self.expected_guest = None;
        self.tab = tab;
        self.page = 0;
        self.focus = None;
        self.confirm = None;
        self.detail = None;
        self.detail_target = None;
        self.detail_fresh = false;
        self.slot = None;
        self.projection = None;
        self.loading = false;
        self.last_id = 0;
    }

    fn clear_list(&mut self, tab: Tab) {
        match tab {
            Tab::Runs => {
                self.runs.clear();
                self.runs_loaded = false;
            }
            Tab::Rules => self.rules.clear(),
            Tab::Seasons => {
                self.seasons = SeasonData::Unknown;
                self.projection = None;
            }
            Tab::Reviews => self.reviews.clear(),
            Tab::Guests => self.guests.clear(),
            Tab::Audit => self.audit.clear(),
            Tab::Players => {}
        }
    }
}

fn checked_reason(raw: &str) -> Result<String, String> {
    let reason = raw.trim();
    if reason.is_empty() || reason.chars().count() > 500 {
        return Err("请填写 1 至 500 字的操作原因".into());
    }
    Ok(reason.to_owned())
}

impl AdminV2 {
    // 确认时再次核对已载入的对象，不用可编辑的查询框或数组下标生成写入目标。
    fn check_target(&self, change: &Change) -> bool {
        if self.loading {
            return false;
        }
        match change {
            Change::Publish(id) => {
                self.tab == Tab::Runs && self.focus.as_ref().is_some_and(|f| f.publishable(id))
            }
            Change::Rollback(id) => {
                self.tab == Tab::Runs && self.focus.as_ref().is_some_and(|f| f.rollback_target(id))
            }
            Change::Season(_) => self.tab == Tab::Seasons,
            Change::Decision(game, _) => {
                self.tab == Tab::Reviews
                    && self.detail_fresh
                    && self.detail.as_ref().is_some_and(|d| game.matches(d))
            }
            Change::Identity(game, slot, ..) => {
                self.tab == Tab::Reviews
                    && self.detail_fresh
                    && self.slot == Some(*slot)
                    && self
                        .detail
                        .as_ref()
                        .is_some_and(|d| game.matches(d) && unique_slot(d, *slot))
            }
            Change::Start(Some(cfg)) => {
                self.tab == Tab::Rules && !self.rules.is_empty() && cfg.validate().is_ok()
            }
            Change::Start(None) => self.tab == Tab::Runs && self.runs_loaded,
            Change::StartV3(cfg) => {
                self.tab == Tab::Runs
                    && self.runs_loaded
                    && self.focus.is_none()
                    && cfg.algorithm == RatingAlgorithm::V3
                    && cfg.validate().is_ok()
            }
            Change::Delete(..) | Change::Unbind(..) => self.tab == Tab::Players,
        }
    }
}

impl ZhenxinApp {
    pub(crate) fn automatic_review(&self, detail: &MatchDetailResponse) -> bool {
        self.roster.supports_auto_recalculation() && detail.review_revision.is_some()
    }

    pub(crate) fn invalidate_admin_match(&mut self) {
        let s = &mut self.admin_v2;
        s.detail = None;
        s.detail_fresh = false;
        s.slot = None;
        if matches!(s.confirm, Some(Change::Decision(..) | Change::Identity(..))) {
            s.confirm = None;
            self.admin_feedback = Some((false, "正式批次已变化，请重新核对对局。".into()));
        }
        if s.tab == Tab::Reviews && !s.submitting {
            s.loading = false;
            s.last_id = 0;
        }
    }

    pub(crate) fn reload_admin_reviews(&mut self) {
        if self.active_tab != NavTab::Admin
            || self.admin_v2.tab != Tab::Reviews
            || self.admin_v2.submitting
            || self.admin_v2.confirm.is_some()
        {
            return;
        }
        let op = self
            .admin_v2
            .detail_target
            .clone()
            .map_or(Op::List(Tab::Reviews), Op::Match);
        self.send_admin(op);
    }

    fn admin_verified(&self) -> bool {
        self.admin_auth.verified && !self.admin_auth.checking
    }

    pub(crate) fn render_admin_v2(
        &mut self,
        palette: Palette,
        density: DensityMetrics,
        cx: &mut Context<Self>,
    ) -> Div {
        if !self.admin_verified() {
            return gpui::div();
        }
        if !self.admin_v2.started {
            self.admin_v2.started = true;
            self.send_admin(Op::List(Tab::Runs));
        }
        let entity = cx.entity();
        let session_id = self.admin_v2.session_id;
        let request_id = self.admin_v2.last_id;
        let tab = self.admin_v2.tab;
        let query = sanitize_riot_query(&self.admin_riot_query.read(cx).value());
        let query_matches = !query.is_empty() && query == self.admin_lookup.query;
        admin::render(
            self,
            query_matches,
            palette,
            density,
            Rc::new(move |action, w, cx| {
                entity.update(cx, |app, cx| {
                    if app.admin_verified()
                        && app.active_tab == NavTab::Admin
                        && app.admin_v2.session_id == session_id
                        && app.admin_v2.last_id == request_id
                        && app.admin_v2.tab == tab
                        && !app.admin_v2.submitting
                    {
                        if let Err(message) = app.admin_action(action, w, cx) {
                            app.admin_feedback = Some((false, message));
                        }
                        cx.notify();
                    }
                });
            }),
        )
    }

    fn send_admin(&mut self, op: Op) {
        if !self.admin_verified() || self.admin_v2.submitting {
            return;
        }
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        self.admin_v2.last_id = id;
        self.admin_v2.loading = true;
        self.admin_v2.submitting = op.writes();
        if let Op::Match(game) = &op {
            self.admin_v2.detail_target = Some(game.clone());
            self.admin_v2.detail_fresh = false;
        }
        if let Op::List(tab) = &op {
            self.admin_v2.clear_list(*tab);
        }
        self.runtime.send(AppCommand::AdminV2(Request {
            gen: self.config_gen,
            auth_id: self.admin_v2.auth_id,
            id,
            op,
        }));
    }

    fn admin_tab(&mut self, tab: Tab) {
        if self.admin_v2.tab == Tab::Players && tab == Tab::Players {
            self.refresh_published_roster();
            return;
        }
        if self.admin_v2.expected_guest.is_some() {
            self.admin_lookup.invalidate();
        }
        self.admin_v2.select_tab(tab);
        match tab {
            Tab::Players => self.refresh_published_roster(),
            _ => self.send_admin(Op::List(tab)),
        }
    }

    pub(crate) fn open_admin_match(
        &mut self,
        platform_id: String,
        game_id: i64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.admin_verified() || self.admin_v2.submitting {
            return;
        }
        self.active_tab = NavTab::Admin;
        self.admin_feedback = None;
        if self.admin_v2.expected_guest.is_some() {
            self.admin_lookup.invalidate();
        }
        self.admin_v2.select_tab(Tab::Reviews);
        set(&self.admin_v2.platform, &platform_id, window, cx);
        set(&self.admin_v2.game, game_id.to_string(), window, cx);
        match Game::parse(&platform_id, &game_id.to_string()) {
            Ok(game) => self.send_admin(Op::Match(game)),
            Err(err) => self.admin_feedback = Some((false, err)),
        }
    }

    fn ask_admin(
        &mut self,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if let Change::Season(change) = &change {
            self.validate_season_change(change)?;
        }
        if !self.check_admin_target(&change) {
            return Err("操作目标已变更，请刷新后重试".into());
        }
        set(&self.admin_v2.reason, "", window, cx);
        self.admin_v2.session_id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        self.admin_v2.confirm = Some(change);
        self.admin_feedback = None;
        Ok(())
    }

    fn check_admin_target(&self, change: &Change) -> bool {
        if matches!(change, Change::Identity(..) | Change::Decision(..))
            && !self.admin_v2.detail.as_ref().is_some_and(|d| {
                self.roster
                    .matches_publication(&d.run_id, &d.rule_version, d.roster_revision)
            })
        {
            return false;
        }
        self.admin_v2.check_target(change)
            && match change {
                Change::Decision(_, decision) => self.admin_v2.detail.as_deref().is_some_and(|d| {
                    d.auto_recalculation.is_none()
                        && !(decision.is_none()
                            && self.automatic_review(d)
                            && has_reason(d, "INGEST_CONFLICT"))
                }),
                Change::Identity(_, _, subject, _) => valid_subject(
                    subject.as_deref(),
                    &self.roster.players,
                    &self.admin_v2.guests,
                ),
                Change::Delete(pid, _) | Change::Unbind(_, pid, _) => {
                    self.admin_selected_player_id.as_ref() == Some(pid)
                }
                _ => true,
            }
    }

    fn confirm_admin(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(change) = self.admin_v2.confirm.as_ref() else {
            return Ok(());
        };
        if !self.check_admin_target(change) {
            return Err("目标已失效，请取消并刷新".into());
        }
        if let Change::Season(change) = change {
            self.validate_season_change(change)?;
        }
        let reason = if change.requires_reason() {
            checked_reason(&self.admin_v2.reason.read(cx).value())?
        } else {
            String::new()
        };
        self.admin_feedback = None;
        let Some(change) = self.admin_v2.confirm.take() else {
            return Ok(());
        };
        let op = match change {
            Change::Start(cfg) => Op::Start(cfg, reason),
            Change::StartV3(cfg) => Op::StartV3(cfg, reason),
            Change::Publish(_) => {
                let f = self.admin_v2.focus.as_ref().ok_or("未取得发布批次")?;
                f.publish_op(reason)
            }
            Change::Rollback(id) => {
                let f = self.admin_v2.focus.as_ref().ok_or("未取得回退批次")?;
                let algorithm =
                    rule_algorithm(&f.run.rule_version).ok_or("不支持回退目标的评分规则")?;
                Op::Rollback(id, algorithm, reason, f.diff_has_seasons())
            }
            Change::Season(change) => {
                self.admin_v2.projection = None;
                Op::SeasonChange(change, reason)
            }
            Change::Decision(game, decision) => {
                let detail = self.admin_v2.detail.as_deref().ok_or("请重新核对对局")?;
                let base = DecisionBase::from_detail(self.automatic_review(detail), detail);
                Op::Decision(game, decision, reason, base)
            }
            Change::Identity(game, slot, subject, _) => Op::Identity(game, slot, subject, reason),
            Change::Unbind(puuid, player_id, _) => {
                if !self
                    .roster
                    .players
                    .iter()
                    .any(|p| p.id == player_id && p.accounts.iter().any(|a| a.puuid == puuid))
                {
                    return Err("绑定已变更，请刷新名单".into());
                }
                self.runtime
                    .send(AppCommand::UnbindAccount { puuid, player_id });
                return Ok(());
            }
            Change::Delete(player_id, display_name) => {
                if !self
                    .roster
                    .players
                    .iter()
                    .any(|p| p.id == player_id && p.display_name == display_name)
                {
                    return Err("玩家信息已变更，请刷新名单".into());
                }
                self.runtime.send(AppCommand::DeletePlayer {
                    player_id,
                    display_name,
                });
                return Ok(());
            }
        };
        self.send_admin(op);
        Ok(())
    }

    fn validate_season_change(&self, change: &SeasonChange) -> Result<(), String> {
        change.validate(
            &self.admin_v2.seasons,
            self.admin_v2.projection.as_ref(),
            seasons::now(),
        )
    }

    fn admin_action(
        &mut self,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.admin_v2.confirm.is_some()
            && !matches!(action, Action::Confirm | Action::Cancel | Action::Page(_))
        {
            return Ok(());
        }
        match action {
            Action::Go(tab) => {
                self.admin_feedback = None;
                self.admin_tab(tab);
            }
            Action::Refresh => {
                self.admin_feedback = None;
                if self.admin_v2.loading {
                    return Ok(());
                }
                self.runtime.send(AppCommand::RefreshRatingStatus);
                self.refresh_published_roster();
                if let Some(f) = &mut self.admin_v2.focus {
                    f.diff = None;
                    let id = f.run.id.clone();
                    self.send_admin(Op::Inspect(id));
                } else if let Some(game) = self.admin_v2.detail_target.clone() {
                    self.admin_v2.slot = None;
                    self.send_admin(Op::Match(game));
                } else {
                    self.admin_tab(self.admin_v2.tab);
                }
            }
            Action::RetryRating(task_id) => {
                if !self.server.connected
                    || self.admin_v2.loading
                    || !self.roster.rating_task().is_some_and(|task| {
                        !task_id.is_empty() && task.task_id == task_id && task.status == "failed"
                    })
                {
                    return Err("任务状态已变化，请刷新后重试".into());
                }
                self.admin_feedback = None;
                self.send_admin(Op::RetryRating(task_id));
            }
            Action::Verify => self.reverify_admin(window, cx),
            Action::Page(n) => self.admin_v2.page = n,
            Action::LoadRule(cfg) => {
                cfg.validate()?;
                self.admin_v2.load_rule(cfg, window, cx);
                self.admin_feedback = None;
            }
            Action::EditRun => {
                let values =
                    std::array::from_fn(|i| self.admin_v2.inputs[i].read(cx).value().to_string());
                let cfg = parse_fields(values, &self.admin_v2.base)?;
                self.ask_admin(Change::Start(Some(cfg)), window, cx)?;
            }
            Action::PrepareV3 => {
                if self.admin_v2.tab != Tab::Runs
                    || !self.admin_v2.runs_loaded
                    || self.admin_v2.loading
                    || self.admin_v2.focus.is_some()
                {
                    return Err("请返回批次列表并刷新后重试".into());
                }
                self.admin_feedback = None;
                self.send_admin(Op::PrepareV3);
            }
            Action::PreviewSeason
            | Action::ScheduleSeason
            | Action::CancelSeasonSchedule
            | Action::ProjectSeason => {
                if self.admin_v2.tab != Tab::Seasons || self.admin_v2.loading {
                    return Err("请先加载赛季数据".into());
                }
                let state = &self.admin_v2;
                let target = state.seasons.target().cloned().ok_or("请先加载赛季数据")?;
                let change = match action {
                    Action::PreviewSeason => SeasonChange::Preview {
                        target,
                        start: seasons::read_start(&state.season_start.read(cx).value())?,
                        end: seasons::read_end(&state.season_end.read(cx).value())?,
                    },
                    Action::ScheduleSeason => SeasonChange::Schedule {
                        target,
                        end: Some(
                            seasons::read_end(&state.season_end.read(cx).value())?
                                .ok_or("请填写计划结束时间；如需取消，请用“取消计划结束”")?,
                        ),
                    },
                    Action::CancelSeasonSchedule => SeasonChange::Schedule { target, end: None },
                    Action::ProjectSeason => {
                        if state.seasons.running(seasons::now()).is_none() {
                            return Err("当前没有可结算的正式赛季，请刷新".into());
                        }
                        self.admin_v2.projection = None;
                        self.admin_v2.page = 0;
                        self.admin_feedback = None;
                        self.send_admin(Op::SeasonProjection(target));
                        return Ok(());
                    }
                    _ => unreachable!(),
                };
                self.ask_admin(Change::Season(change), window, cx)?;
            }
            Action::Inspect(id) => {
                self.admin_feedback = None;
                self.admin_v2.page = 0;
                self.admin_v2.focus = None;
                self.send_admin(Op::Inspect(id));
            }
            Action::Find => {
                let game = Game::parse(
                    &self.admin_v2.platform.read(cx).value(),
                    &self.admin_v2.game.read(cx).value(),
                )?;
                self.open_admin_match(game.0, game.1, window, cx);
            }
            Action::Open(game) => self.open_admin_match(game.0, game.1, window, cx),
            Action::Slot(game, slot) => {
                if !self.admin_v2.detail_fresh
                    || !self
                        .admin_v2
                        .detail
                        .as_ref()
                        .is_some_and(|d| game.matches(d) && unique_slot(d, slot))
                {
                    return Err("参赛槽位已变更或不唯一，请重新载入对局".into());
                }
                self.admin_v2.slot = (self.admin_v2.slot != Some(slot)).then_some(slot);
                self.admin_v2.page = 0;
                if self.admin_v2.slot.is_some() {
                    self.send_admin(Op::List(Tab::Guests));
                }
            }
            Action::Ask(change) => self.ask_admin(change, window, cx)?,
            Action::Confirm => self.confirm_admin(cx)?,
            Action::Cancel => {
                self.admin_v2.confirm = None;
                if self.admin_v2.projection.take().is_some() {
                    self.admin_v2.page = 0;
                }
                self.admin_v2.session_id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
                self.admin_feedback = None;
            }
            Action::Guest(label, id) => {
                if self.admin_v2.tab != Tab::Guests
                    || stable_guest_puuid(&id).is_none()
                    || !self.admin_v2.guests.iter().any(|g| g.subject_id == id)
                {
                    return Err("访客已变更，请刷新后重新选择".into());
                }
                self.admin_tab(Tab::Players);
                self.admin_v2.expected_guest = Some(id);
                self.admin_feedback = None;
                set(&self.admin_riot_query, &label, window, cx);
                self.lookup_summoner_for(LookupTarget::AdminBind, label);
            }
            Action::ClearGuest => {
                self.admin_v2.session_id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
                self.admin_v2.expected_guest = None;
                self.admin_lookup.invalidate();
                set(&self.admin_riot_query, "", window, cx);
            }
            Action::Lookup => self.lookup_summoner_for(
                LookupTarget::AdminBind,
                self.admin_riot_query.read(cx).value().to_string(),
            ),
            Action::Select(pid)
                if self.admin_v2.tab == Tab::Players
                    && self.roster.players.iter().any(|p| p.id == pid) =>
            {
                self.select_admin_player(pid, window, cx)
            }
            Action::Save(pid)
                if self.admin_v2.tab == Tab::Players
                    && self.admin_selected_player_id.as_ref() == Some(&pid)
                    && self.roster.players.iter().any(|p| p.id == pid) =>
            {
                self.save_admin_player(pid, cx);
            }
            Action::Bind(pid, primary) => {
                if self.admin_v2.tab != Tab::Players
                    || self.admin_selected_player_id.as_ref() != Some(&pid)
                    || !self.roster.players.iter().any(|p| p.id == pid)
                {
                    return Err("名单已变更，请重新选择要绑定的玩家".into());
                }
                if !self.admin_guest_matches() {
                    return Err("查找结果与所选访客的 PUUID 不符，不能绑定".into());
                }
                self.bind_lookup_to_player(pid, primary, cx);
            }
            Action::Select(_) | Action::Save(_) => {}
        }
        Ok(())
    }

    pub(crate) fn admin_guest_matches(&self) -> bool {
        self.admin_v2.expected_guest.as_deref().is_none_or(|id| {
            self.admin_lookup
                .result
                .as_ref()
                .is_some_and(|s| stable_guest_puuid(id) == Some(s.puuid.as_str()))
        })
    }

    fn reverify_admin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_admin_v2(window, cx);
        self.admin_auth.verified = false;
        self.admin_auth.checking = true;
        self.active_tab = NavTab::Record;
        self.runtime.send(AppCommand::VerifyAdminKey);
    }

    pub(crate) fn on_admin_v2(
        &mut self,
        resp: Response,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if resp.gen == self.config_gen
            && resp.auth_id == self.admin_v2.auth_id
            && self.admin_verified()
            && resp.result.as_ref().is_err_and(ApiError::is_auth_failure)
        {
            self.reverify_admin(window, cx);
            return;
        }
        if !self.admin_verified()
            || !current_response(
                &resp,
                self.config_gen,
                self.admin_v2.auth_id,
                self.admin_v2.loading.then_some(self.admin_v2.last_id),
            )
        {
            return;
        }
        let writing = self.admin_v2.submitting;
        self.admin_v2.loading = false;
        self.admin_v2.submitting = false;
        let reply = match resp.result {
            Ok(reply) => reply,
            Err(err) => {
                let hint = if err.is_conflict() {
                    "；请刷新数据并重新核对后再操作"
                } else if writing {
                    "；请先刷新核实提交结果，不要重复操作"
                } else {
                    ""
                };
                if writing || err.is_conflict() {
                    if self.admin_v2.tab == Tab::Runs {
                        self.admin_v2.focus = None;
                        self.admin_v2.clear_list(Tab::Runs);
                    } else if writing && self.admin_v2.tab == Tab::Rules {
                        self.admin_v2.clear_list(Tab::Rules);
                    } else if self.admin_v2.tab == Tab::Seasons {
                        self.admin_v2.clear_list(Tab::Seasons);
                    }
                    self.admin_v2.detail_fresh = false;
                }
                if err.is_conflict() {
                    self.runtime.send(AppCommand::RefreshRatingStatus);
                }
                if self.admin_v2.tab == Tab::Reviews {
                    self.admin_v2.slot = None;
                }
                self.admin_feedback = Some((false, format!("{err}{hint}")));
                return;
            }
        };
        if writing {
            self.runtime.send(AppCommand::RefreshRatingStatus);
        }
        match reply {
            Reply::Runs(runs) => {
                self.admin_v2.runs = runs;
                self.admin_v2.runs_loaded = true;
            }
            Reply::PreparedV3(cfg) => {
                if let Err(err) = self.ask_admin(Change::StartV3(cfg), window, cx) {
                    self.admin_feedback = Some((false, err));
                }
            }
            Reply::Rules(rules) => {
                let cfg = rules
                    .iter()
                    .find(|r| r.active && editable_rule(r))
                    .map(|r| r.config.clone())
                    .unwrap_or_default();
                self.admin_v2.load_rule(cfg, window, cx);
                self.admin_v2.rules = rules;
            }
            Reply::Seasons(data) => {
                let (start, end) = data.current().map_or((None, None), |s| {
                    if s.id == 0 {
                        (s.end_ms, s.scheduled_end_ms)
                    } else {
                        (None, s.end_ms)
                    }
                });
                set(
                    &self.admin_v2.season_start,
                    start.map(seasons::beijing_time).unwrap_or_default(),
                    window,
                    cx,
                );
                set(
                    &self.admin_v2.season_end,
                    end.map(seasons::beijing_time).unwrap_or_default(),
                    window,
                    cx,
                );
                self.admin_v2.seasons = data;
            }
            Reply::SeasonProjection(projection) => {
                let change = Change::Season(SeasonChange::End(projection.target.clone()));
                self.admin_v2.projection = Some(projection);
                if let Err(err) = self.ask_admin(change, window, cx) {
                    self.admin_v2.projection = None;
                    self.admin_feedback = Some((false, err));
                }
            }
            Reply::Guests(mut guests) => {
                // 单局临时身份不能在另一局复用。
                guests.retain(|g| stable_guest_puuid(&g.subject_id).is_some());
                self.admin_v2.guests = guests;
            }
            Reply::Reviews(items) => self.admin_v2.reviews = items,
            Reply::Audit(items) => self.admin_v2.audit = items,
            Reply::Match(detail) => {
                if !self.roster.matches_publication(
                    &detail.run_id,
                    &detail.rule_version,
                    detail.roster_revision,
                ) {
                    self.admin_v2.detail = None;
                    self.admin_v2.detail_fresh = false;
                    self.admin_v2.slot = None;
                    self.admin_feedback = Some((
                        false,
                        "评分批次或名单已变更，正在刷新。请重新打开对局核对。".into(),
                    ));
                    self.refresh_published_roster();
                    return;
                }
                self.admin_v2.detail = Some(detail);
                self.admin_v2.detail_fresh = true;
            }
            Reply::Staged(game, summary) => {
                self.admin_feedback = Some((
                    true,
                    format!("{summary} · 已保存候选。请创建历史试算，核对差异后发布。"),
                ));
                self.admin_v2.slot = None;
                self.send_admin(Op::Match(game));
            }
            Reply::DecisionQueued(game, summary, status) => {
                let label =
                    crate::state::RatingWork::automatic(Some(&status.auto_recalculation)).label();
                self.admin_feedback = Some((
                    true,
                    format!("{summary} · 已提交自动重算。{label}，正式评分以发布结果为准。"),
                ));
                self.apply_rating_task(status);
                self.admin_v2.slot = None;
                if !self.roster.awaiting_rating_publication() && !self.admin_v2.loading {
                    self.send_admin(Op::Match(game));
                }
            }
            Reply::RatingRetried(status) => {
                self.admin_feedback = Some((true, "已重新排队，等待服务端自动重算并发布。".into()));
                self.apply_rating_task(status);
                if !self.roster.awaiting_rating_publication() && !self.admin_v2.loading {
                    self.reload_admin_reviews();
                }
            }
            Reply::Run(run) => {
                let id = run.id.clone();
                if writing {
                    // 试算和回退可能先返回 queued；保留当前请求号，让首轮轮询生效。
                    self.admin_v2.tab = Tab::Runs;
                    self.admin_v2.page = 0;
                }
                let focus = self.admin_v2.focus.insert(Focus {
                    run: *run,
                    diff: None,
                });
                if focus.pending() {
                    let ticket = resp.id;
                    cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor()
                            .timer(Duration::from_millis(1200))
                            .await;
                        let _ = this.update_in(cx, |app, _, cx| {
                            if app.admin_v2.last_id == ticket
                                && app.admin_verified()
                                && !app.admin_v2.loading
                                && app.admin_v2.tab == Tab::Runs
                            {
                                app.send_admin(Op::Inspect(id));
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                } else if focus.can_preview() {
                    self.send_admin(Op::Diff(id));
                }
            }
            Reply::Diff(id, diff) => {
                if let Some(f) = &mut self.admin_v2.focus {
                    f.accept_diff(&id, diff);
                }
            }
            Reply::Published(run) => {
                if self.roster.run_id != run.id {
                    self.roster.expected_run = Some(run.id.clone());
                }
                self.invalidate_publication_views();
                let tab = if self.admin_v2.tab == Tab::Seasons {
                    Tab::Seasons
                } else {
                    Tab::Runs
                };
                self.admin_feedback =
                    Some((true, format!("已发布 {} · 正在同步正式榜与战绩", run.id)));
                // 名单返回后，按新批次统一刷新战绩；不要先用旧名单发战绩请求。
                self.roster.loading = true;
                self.runtime.send(AppCommand::RefreshRoster);
                self.admin_tab(tab);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zhenxin_core::{IngestParticipant, MatchIngestPayload, PlayerProfile};

    fn synthetic_game() -> MatchDetailResponse {
        MatchDetailResponse {
            match_data: MatchIngestPayload {
                platform_id: "CN".into(),
                game_id: 42,
                participants: [7, 2]
                    .map(|participant_id| IngestParticipant {
                        participant_id,
                        ..Default::default()
                    })
                    .into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    fn run(status: &str) -> RatingRun {
        RatingRun {
            id: "synthetic-candidate".into(),
            rule_version: "rating-v2.1".into(),
            parent_id: Some("synthetic-base".into()),
            status: status.into(),
            ..Default::default()
        }
    }

    #[test]
    fn match_key_and_slot_are_not_inferred_from_array_positions() {
        let key = Game::parse(" cn ", "42").unwrap();
        assert_eq!(key.path(), "/api/v2/admin/matches/CN/42");
        assert!(Game::parse(&"A".repeat(32), "42").is_ok());
        assert!(Game::parse(&"A".repeat(33), "42").is_err());
        assert!(Game::parse("CN/other", "42").is_err());
        assert!(Game::parse("CN", "0").is_err());
        let mut detail = synthetic_game();
        assert!(key.matches(&detail));
        assert!(!Game("HN1".into(), 42).matches(&detail));
        assert!(!Game("CN".into(), 43).matches(&detail));
        assert!(unique_slot(&detail, 7));
        assert!(!unique_slot(&detail, 1));
        detail.match_data.participants[1].participant_id = 7;
        assert!(!unique_slot(&detail, 7));
        detail.match_data.participants[1].participant_id = 0;
        assert!(!unique_slot(&detail, 0));
    }

    #[test]
    fn identity_targets_are_exact_and_temporary_is_never_reusable() {
        let players = [PlayerProfile {
            id: "player-1".into(),
            display_name: "same-name".into(),
            ..Default::default()
        }];
        let guests = ["guest:account-2", "guest:temporary:CN:42:7"].map(|id| GuestSummary {
            subject_id: id.into(),
            account_label: "same-name".into(),
            ..Default::default()
        });
        for subject in [
            None,
            Some("temporary"),
            Some("player-1"),
            Some("guest:account-2"),
        ] {
            assert!(valid_subject(subject, &players, &guests));
        }
        for subject in [
            "",
            "same-name",
            "guest:",
            "guest:Account-2",
            "guest:temporary:CN:42:7",
        ] {
            assert!(!valid_subject(Some(subject), &players, &guests));
        }
        assert_eq!(stable_guest_puuid("guest:account-2"), Some("account-2"));
    }

    #[test]
    fn stage_contract_requires_pending_ack_and_keeps_public_decision_separate() {
        let reason = "纠正本局";
        for subject_id in [None, Some("temporary".into()), Some("player-1".into())] {
            let body = serde_json::to_value(IdentityRequest {
                subject_id: subject_id.clone(),
                reason: reason.into(),
            })
            .unwrap();
            assert_eq!(body, json!({"subjectId": subject_id, "reason": reason}));
        }
        assert!(serde_json::from_value::<IdentityReceipt>(json!({})).is_err());
        assert!(
            serde_json::from_value::<IdentityReceipt>(json!({"pendingReview":false}))
                .unwrap()
                .confirm()
                .is_err()
        );
        assert!(
            serde_json::from_value::<IdentityReceipt>(json!({"pendingReview":true}))
                .unwrap()
                .confirm()
                .is_ok()
        );

        let game = Game("CN".into(), 42);
        let mut detail = synthetic_game();
        detail.manual_override = Some(false);
        detail.decision.reason_codes.push("INGEST_CONFLICT".into());
        assert!(validate_staged_decision(&game, &detail).is_err());
        detail.decision.reason_codes.push("PENDING_HISTORY".into());
        assert!(validate_staged_decision(&game, &detail).is_ok());
        assert!(validate_staged_decision(&Game("CN".into(), 43), &detail).is_err());
        assert_eq!(detail.manual_override, Some(false));
        assert_eq!(
            decision_body(None, reason, None),
            json!({"manualOverride": null, "reason": reason})
        );
    }

    #[tokio::test]
    async fn automatic_review_and_retry_use_checked_revisions_and_exact_task() {
        use axum::{
            extract::State,
            routing::{patch, post},
            Json, Router,
        };
        use zhenxin_core::AutoRecalculation;

        let task = AutoRecalculation {
            task_id: "synthetic-task".into(),
            status: "queued".into(),
            pending_count: 1,
            ..Default::default()
        };
        let mut detail = synthetic_game();
        detail.run_id = "synthetic-run".into();
        detail.roster_revision = 8;
        assert!(DecisionBase::from_detail(true, &detail).is_none());
        detail.review_revision = Some(19);
        assert!(DecisionBase::from_detail(false, &detail).is_none());
        let router = Router::new()
            .route(
                "/api/v2/admin/matches/CN/42/decision",
                patch(
                    |State((mut detail, task)): State<(MatchDetailResponse, AutoRecalculation)>,
                     Json(body): Json<serde_json::Value>| async move {
                        if body.get("autoApply").is_some() {
                            assert_eq!(
                                body,
                                json!({"manualOverride":true, "reason":"核对原报", "autoApply":true,
                            "runId":"synthetic-run", "rosterRevision":8, "reviewRevision":19})
                            );
                            detail.auto_recalculation = Some(task);
                        } else {
                            assert_eq!(
                                body,
                                json!({"manualOverride":null, "reason":"恢复自动判定"})
                            );
                            detail.decision.reason_codes.push("PENDING_HISTORY".into());
                        }
                        Json(detail)
                    },
                ),
            )
            .route(
                "/api/v2/admin/rating-status/retry",
                post(
                    |State((detail, task)): State<(MatchDetailResponse, AutoRecalculation)>,
                     Json(body): Json<serde_json::Value>| async move {
                        assert_eq!(body, json!({"taskId":"synthetic-task"}));
                        Json(RatingStatusResponse {
                            run_id: detail.run_id,
                            roster_revision: detail.roster_revision,
                            auto_recalculation: task,
                        })
                    },
                ),
            )
            .with_state((detail.clone(), task));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = ServerClient::loopback(addr);
        let game = Game("CN".into(), 42);
        let base = DecisionBase::from_detail(true, &detail);
        let queued = request(
            &client,
            Op::Decision(game.clone(), Some(true), "核对原报".into(), base),
        )
        .await
        .unwrap();
        assert!(
            matches!(queued, Reply::DecisionQueued(key, _, status) if key == game && status.auto_recalculation.task_id == "synthetic-task")
        );
        let staged = request(
            &client,
            Op::Decision(game.clone(), None, "恢复自动判定".into(), None),
        )
        .await
        .unwrap();
        assert!(matches!(staged, Reply::Staged(key, _) if key == game));
        let retried = request(&client, Op::RetryRating("synthetic-task".into()))
            .await
            .unwrap();
        assert!(
            matches!(retried, Reply::RatingRetried(status) if status.auto_recalculation.is_pending())
        );
        server.abort();
    }

    #[test]
    fn publication_needs_the_selected_ready_v2_candidates_diff() {
        let id = "synthetic-candidate";
        let mut f = Focus {
            run: run("queued"),
            diff: None,
        };
        assert!(f.pending());
        f.accept_diff(id, RunDiff::default());
        assert!(!f.publishable(id));
        f.run.status = "ready".into();
        assert!(!f.publishable(id));
        f.accept_diff("other-candidate", RunDiff::default());
        assert!(!f.publishable(id));
        f.accept_diff(id, RunDiff::default());
        assert!(f.publishable(id));
        assert!(!f.publishable("other-candidate"));
        f.run.active = true;
        assert!(!f.publishable(id));
        f.run.active = false;
        f.run.status = "stale".into();
        assert!(!f.publishable(id));
        f.run.status = "ready".into();
        f.run.parent_id = None;
        assert!(!f.publishable(id));
    }

    #[test]
    fn v3_publication_requires_coverage_and_v1_is_read_only() {
        let id = "synthetic-candidate";
        let mut f = Focus {
            run: run("ready"),
            diff: None,
        };
        f.run.rule_version = "rating-v3.0".into();
        f.accept_diff(id, RunDiff::default());
        assert!(f.can_preview());
        assert!(!f.publishable(id));
        f.accept_diff(
            id,
            RunDiff {
                v3: Some(Default::default()),
                ..Default::default()
            },
        );
        assert!(f.publishable(id));
        f.run.status = "published".into();
        assert!(f.rollback_target(id));
        f.run.rule_version = "rating-v1.2".into();
        assert!(!f.can_preview());
        assert!(!f.rollback_target(id));
        assert!(rule_algorithm("rating-v3.").is_none());
        assert!(rule_algorithm("rating-v3.unknown").is_none());
        assert_eq!(rule_algorithm("rating-v2"), Some(RatingAlgorithm::V2));
    }

    #[test]
    fn rollback_only_selects_historical_v2_and_creates_a_distinct_candidate() {
        let id = "synthetic-candidate";
        let mut f = Focus {
            run: run("published"),
            diff: None,
        };
        assert!(f.rollback_target(id));
        assert!(!f.rollback_target("different"));
        f.run.active = true;
        assert!(!f.rollback_target(id));
        f.run.active = false;
        f.run.rule_version = "rating-v1".into();
        assert!(!f.rollback_target(id));

        assert!(candidate_reply(run("queued"), Some("old-run"), Some(RatingAlgorithm::V2)).is_ok());
        assert!(candidate_reply(run("queued"), Some(id), None).is_err());
        assert!(candidate_reply(run("queued"), None, Some(RatingAlgorithm::V3)).is_err());
        assert!(candidate_reply(run("published"), None, None).is_err());
        let mut invalid = run("queued");
        invalid.parent_id = Some(id.into());
        assert!(candidate_reply(invalid, None, None).is_err());
        let mut v1 = run("queued");
        v1.rule_version = "rating-v1".into();
        assert!(candidate_reply(v1, None, None).is_err());
    }

    #[tokio::test]
    async fn rating_writes_send_top_level_protocol_and_keep_publish_and_rollback_separate() {
        use axum::{
            routing::{get, post},
            Json, Router,
        };
        use serde_json::Value;

        let duration = std::sync::Arc::new(std::sync::atomic::AtomicI32::new(720));
        let server_duration = duration.clone();
        let app = Router::new()
            .route("/api/v2/roster", get(|| async {
                Json(zhenxin_core::RosterResponse {
                    api_version: zhenxin_core::API_VERSION,
                    run_id: "synthetic-base".into(),
                    rule_version: "rating-v2.2".into(),
                    ..Default::default()
                })
            }))
            .route("/api/v2/admin/rating-rules", get(move || async move {
                Json(json!([
                    {"id": "rating-v3.0", "active": false, "config": {"minDurationSecs": 420}},
                    {"id": "rating-v2.2", "active": true, "config": {"minDurationSecs": server_duration.load(Ordering::Relaxed)}}
                ]))
            }))
            .route(
                "/api/v2/admin/rating-runs",
                post(|Json(body): Json<Value>| async move {
                    assert_eq!(body.get("ratingProtocol"), Some(&json!(3)));
                    assert!(body.get("seasonProtocol").is_none());
                    assert_eq!(body.get("reason"), Some(&json!("试算")));
                    assert_eq!(body["config"]["algorithm"], "v3");
                    assert_eq!(body["config"]["minDurationSecs"], 720);
                    let mut result = run("queued");
                    result.rule_version = "rating-v3.0".into();
                    Json(result)
                }),
            )
            .route(
                "/api/v2/admin/rating-runs/synthetic-candidate/publish",
                post(|Json(body): Json<Value>| async move {
                    assert_eq!(body, json!({"ratingProtocol": 3, "reason": "发布"}));
                    let mut result = run("published");
                    result.rule_version = "rating-v3.0".into();
                    result.active = true;
                    Json(result)
                }),
            )
            .route(
                "/api/v2/admin/rating-runs/old-v2/rollback",
                post(|Json(body): Json<Value>| async move {
                    assert_eq!(body, json!({"ratingProtocol": 3, "reason": "回退"}));
                    let mut result = run("ready");
                    result.id = "synthetic-rollback".into();
                    Json(result)
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = ServerClient::loopback(listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        assert!(matches!(
            request(&client, Op::List(Tab::Seasons)).await,
            Ok(Reply::Seasons(SeasonData::Unsupported))
        ));
        let Reply::PreparedV3(config) = request(&client, Op::PrepareV3).await.unwrap() else {
            panic!("未返回继承的第五版规则");
        };
        assert_eq!(config.min_duration_secs, 720);
        duration.store(900, Ordering::Relaxed);
        let err = request(&client, Op::StartV3(config.clone(), "试算".into()))
            .await
            .unwrap_err();
        assert!(err.message.contains("最短时长已变更"));
        duration.store(720, Ordering::Relaxed);
        let start = request(&client, Op::StartV3(config, "试算".into()))
            .await
            .unwrap();
        assert!(matches!(start, Reply::Run(r) if is_v3(&r.rule_version) && !r.active));
        let publish = request(
            &client,
            Op::Publish(
                "synthetic-candidate".into(),
                "rating-v3.0".into(),
                "发布".into(),
                false,
            ),
        )
        .await
        .unwrap();
        assert!(matches!(publish, Reply::Published(r) if r.active));
        let rollback = request(
            &client,
            Op::Rollback("old-v2".into(), RatingAlgorithm::V2, "回退".into(), false),
        )
        .await
        .unwrap();
        assert!(matches!(rollback, Reply::Run(r) if r.id == "synthetic-rollback" && !r.active));
        server.abort();
    }

    #[tokio::test]
    async fn first_season_preview_uses_official_run_and_candidate_diff_drives_publish_protocol() {
        use axum::{
            routing::{get, post},
            Json, Router,
        };
        use serde_json::Value;
        use zhenxin_core::{RosterResponse, Season, SeasonSummary, API_VERSION};

        let app = Router::new()
            .route("/api/v2/seasons", get(|| async { Json(Vec::<SeasonSummary>::new()) }))
            .route("/api/v2/roster", get(|| async { Json(RosterResponse {
                api_version: API_VERSION, run_id: "synthetic-base".into(), rule_version: "rating-v3.0".into(), ..Default::default()
            }) }))
            .route("/api/v2/admin/seasons/preview", post(|Json(body): Json<Value>| async move {
                assert_eq!(body, json!({"startMs": 2_000, "endMs": null, "runId": "synthetic-base", "reason": "首季", "ratingProtocol": 3, "seasonProtocol": 1}));
                Json(RatingRun { rule_version: "rating-v3.0".into(), ..run("ready") })
            }))
            .route("/api/v2/admin/rating-runs/synthetic-candidate/diff", get(|| async { Json(RunDiff {
                v3: Some(Default::default()),
                seasons: vec![SeasonSummary { season: Season { id: 0, end_ms: Some(2_000), ..Default::default() }, ..Default::default() }],
                ..Default::default()
            }) }))
            .route("/api/v2/admin/rating-runs/synthetic-candidate/publish", post(|Json(body): Json<Value>| async move {
                assert_eq!(body, json!({"reason": "发布首季", "ratingProtocol": 3, "seasonProtocol": 1}));
                Json(RatingRun { active: true, rule_version: "rating-v3.0".into(), ..run("published") })
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = ServerClient::loopback(listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let Reply::Seasons(data) = request(&client, Op::List(Tab::Seasons)).await.unwrap() else {
            panic!("未取得赛季数据")
        };
        assert!(data.current().is_none());
        let target = data.target().unwrap().clone();
        let Reply::Run(run) = request(
            &client,
            Op::SeasonChange(
                SeasonChange::Preview {
                    target,
                    start: 2_000,
                    end: None,
                },
                "首季".into(),
            ),
        )
        .await
        .unwrap() else {
            panic!("未取得候选")
        };
        let id = run.id.clone();
        let mut focus = Focus {
            run: *run,
            diff: None,
        };
        assert!(!focus.publishable(&id));
        let Reply::Diff(id, diff) = request(&client, Op::Diff(id)).await.unwrap() else {
            panic!("未取得差异")
        };
        focus.accept_diff(&id, diff);
        assert!(focus.publishable(&id));
        assert!(
            matches!(request(&client, focus.publish_op("发布首季".into())).await, Ok(Reply::Published(r)) if r.id == id && r.active)
        );
        server.abort();
    }

    #[tokio::test]
    async fn active_seasons_send_protocol_for_trials_and_rollback() {
        use axum::{
            routing::{get, post},
            Json, Router,
        };
        use serde_json::Value;

        let app = Router::new()
            .route(
                "/api/v2/roster",
                get(|| async {
                    Json(zhenxin_core::RosterResponse {
                        api_version: zhenxin_core::API_VERSION,
                        run_id: "synthetic-base".into(),
                        rule_version: "rating-v3.0".into(),
                        seasons: vec![Default::default()],
                        season_id: Some(0),
                        ..Default::default()
                    })
                }),
            )
            .route(
                "/api/v2/admin/rating-runs",
                post(|Json(body): Json<Value>| async move {
                    assert_eq!(
                        body,
                        json!({"reason": "试算", "ratingProtocol": 3, "seasonProtocol": 1})
                    );
                    Json(RatingRun {
                        rule_version: "rating-v3.0".into(),
                        ..run("queued")
                    })
                }),
            )
            .route(
                "/api/v2/admin/rating-runs/older/rollback",
                post(|Json(body): Json<Value>| async move {
                    assert_eq!(
                        body,
                        json!({"reason": "回退", "ratingProtocol": 3, "seasonProtocol": 1})
                    );
                    Json(RatingRun {
                        rule_version: "rating-v3.0".into(),
                        ..run("ready")
                    })
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = ServerClient::loopback(listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        assert!(matches!(
            request(&client, Op::Start(None, "试算".into())).await,
            Ok(Reply::Run(_))
        ));
        assert!(matches!(
            request(
                &client,
                Op::Rollback("older".into(), RatingAlgorithm::V3, "回退".into(), false)
            )
            .await,
            Ok(Reply::Run(_))
        ));
        server.abort();
    }

    #[test]
    fn v3_shortcut_requires_one_active_rule_with_an_explicit_duration() {
        let read = |values| {
            let rules: Vec<RuleDuration> = serde_json::from_value(values).unwrap();
            inherited_v3_rule(&rules)
        };
        let active =
            |id, seconds| json!({"id": id, "active": true, "config": {"minDurationSecs": seconds}});
        assert_eq!(
            read(json!([active("rating-v3.2", 800)]))
                .unwrap()
                .min_duration_secs,
            800
        );
        assert_eq!(
            read(json!([active("rating-v1", 300)])).unwrap(),
            ScoringConfig::v3()
        );
        for data in [
            json!([]),
            json!([{"id":"rating-v2", "active":false, "config":{"minDurationSecs": 600}}]),
            json!([{"id":"rating-v2", "active":true, "config":{}}]),
            json!([active("rating-v2", 600), active("rating-v3.0", 420)]),
            json!([active("rating-v2", 86401)]),
        ] {
            assert_eq!(read(data).unwrap_err().message, V3_DURATION_HINT);
        }
    }

    #[test]
    fn responses_require_the_current_connection_auth_session_and_request() {
        let resp = Response {
            gen: 7,
            auth_id: 12,
            id: 50,
            result: Ok(Reply::Runs(vec![])),
        };
        assert!(current_response(&resp, 7, 12, Some(50)));
        assert!(!current_response(&resp, 7, 13, Some(50)));
        assert!(!current_response(&resp, 8, 12, Some(50)));
        assert!(!current_response(&resp, 7, 12, Some(51)));
        assert!(!current_response(&resp, 7, 12, None));
    }

    #[test]
    fn rules_and_reasons_reject_invalid_input_without_mutating_the_draft_base() {
        let base = ScoringConfig {
            min_duration_secs: 600,
            ..Default::default()
        };
        let mut values = fields(&base);
        assert_eq!(parse_fields(values.clone(), &base).unwrap(), base);
        values[6] = "NaN".into();
        assert!(parse_fields(values, &base).is_err());
        let mut values = fields(&base);
        values[0] = "419".into();
        assert!(parse_fields(values, &base).is_err());
        assert_eq!(checked_reason("  原因  ").unwrap(), "原因");
        assert!(checked_reason(" \t ").is_err());
        assert!(checked_reason(&"中".repeat(500)).is_ok());
        assert!(checked_reason(&"中".repeat(501)).is_err());
    }

    #[test]
    fn v3_drafts_only_apply_duration_and_require_matching_version_metadata() {
        let base = ScoringConfig::v3();
        let mut values = fields(&base);
        values[0] = "600".into();
        values[6] = "NaN".into();
        let cfg = parse_fields(values.clone(), &base).unwrap();
        assert_eq!(
            cfg,
            ScoringConfig {
                min_duration_secs: 600,
                ..ScoringConfig::v3()
            }
        );
        let mut rule = RatingRuleVersion {
            id: "rating-v3.0".into(),
            config: cfg,
            active: true,
        };
        assert!(editable_rule(&rule));
        rule.config = ScoringConfig::default();
        assert!(!editable_rule(&rule));
        values[0] = "419".into();
        assert!(parse_fields(values, &base).is_err());
        assert_eq!(
            rating_body("试算", None, false),
            json!({"reason": "试算", "ratingProtocol": 3})
        );
    }
}
