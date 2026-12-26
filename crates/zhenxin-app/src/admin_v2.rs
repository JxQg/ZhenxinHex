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
    AuditEntry, GuestSummary, MatchDetailResponse, MatchOverrideRequest, RatingRuleVersion,
    RatingRun, ReviewItem, RunDiff, ScoringConfig,
};

const API: &str = "/api/v2/admin";
// 管理员凭据可以单独更换，不一定会递增 config_gen。重建视图后也不能复用旧请求号。
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Tab {
    Runs,
    Rules,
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

pub(crate) fn stable_guest_puuid(id: &str) -> Option<&str> {
    let puuid = id.strip_prefix("guest:")?;
    (!puuid.is_empty() && !puuid.contains(':')).then_some(puuid)
}

#[derive(Clone, Debug)]
enum Op {
    List(Tab),
    Match(Game),
    Decision(Game, Option<bool>, String),
    Identity(Game, i32, Option<String>, String),
    Start(Option<ScoringConfig>, String),
    Inspect(String),
    Diff(String),
    Publish(String, String),
    Rollback(String, String),
}

impl Op {
    fn writes(&self) -> bool {
        !matches!(
            self,
            Self::List(_) | Self::Match(_) | Self::Inspect(_) | Self::Diff(_)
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
    Run(Box<RatingRun>),
    Diff(String, RunDiff),
    Published(Box<RatingRun>),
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

fn candidate_reply(run: RatingRun, target: Option<&str>) -> Result<Reply, ApiError> {
    if run.id.is_empty()
        || target == Some(run.id.as_str())
        || parent(&run).is_none()
        || !is_v2(&run.rule_version)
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

fn validate_staged_decision(game: &Game, detail: &MatchDetailResponse) -> Result<(), ApiError> {
    if !game.matches(detail) || !has_reason(detail, "PENDING_HISTORY") {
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
            Tab::Players => return Err(ApiError::other("请通过刷新名单获取玩家信息")),
        },
        Op::Match(game) => {
            let detail = client.get_match_detail(&game.0, game.1).await?;
            if !game.matches(&detail) {
                return Err(ApiError::other("返回的对局与请求不一致，请重新载入"));
            }
            Reply::Match(Box::new(detail))
        }
        Op::Decision(game, manual_override, reason) => {
            let body = MatchOverrideRequest {
                manual_override,
                reason,
            };
            let detail: MatchDetailResponse = client
                .request_json(
                    Method::PATCH,
                    &format!("{}/decision", game.path()),
                    Some(&body),
                    true,
                )
                .await?;
            validate_staged_decision(&game, &detail)?;
            let action = match manual_override {
                Some(true) => "确认内战",
                Some(false) => "排除",
                None => "恢复自动判定",
            };
            let summary = format!("{} / {} · {action}", game.0, game.1);
            Reply::Staged(game, summary)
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
        Op::Start(config, reason) => {
            let mut body = json!({"reason":reason});
            if let Some(cfg) = config {
                body["config"] = json!(cfg);
            }
            candidate_reply(
                client
                    .request_json(
                        Method::POST,
                        &format!("{API}/rating-runs"),
                        Some(&body),
                        true,
                    )
                    .await?,
                None,
            )?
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
        Op::Publish(id, reason) => {
            let run: RatingRun = client
                .request_json(
                    Method::POST,
                    &format!("{API}/{}/publish", run_path(&id)),
                    Some(&json!({"reason":reason})),
                    true,
                )
                .await?;
            if run.id != id || !run.active || run.status != "published" || !is_v2(&run.rule_version)
            {
                return Err(ApiError::other("未确认发布结果，请刷新批次列表核实"));
            }
            Reply::Published(Box::new(run))
        }
        Op::Rollback(id, reason) => {
            let path = format!("{API}/{}/rollback", run_path(&id));
            candidate_reply(
                client
                    .request_json(Method::POST, &path, Some(&json!({"reason":reason})), true)
                    .await?,
                Some(&id),
            )?
        }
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
    let num = |i: usize| v[i].trim().parse::<f64>().map_err(|_| invalid(i));
    let config = ScoringConfig {
        min_duration_secs: v[0].trim().parse().map_err(|_| invalid(0))?,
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
    Publish(String),
    Rollback(String),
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
            Self::Publish(id) => format!("发布批次 {id}，替换所有成员看到的正式榜"),
            Self::Rollback(id) => format!("以已发布批次 {id} 为目标，创建回退候选"),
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
    Verify,
    Page(usize),
    LoadRule(ScoringConfig),
    EditRun,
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

pub(crate) fn is_v2(version: &str) -> bool {
    version == "rating-v2" || version.starts_with("rating-v2.")
}

#[derive(Default)]
pub(crate) struct Focus {
    pub run: RatingRun,
    pub diff: Option<RunDiff>,
}

impl Focus {
    pub fn pending(&self) -> bool {
        matches!(self.run.status.as_str(), "queued" | "running")
    }

    pub fn can_preview(&self) -> bool {
        is_v2(&self.run.rule_version)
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
            && self.diff.is_some()
    }
    pub fn rollback_target(&self, id: &str) -> bool {
        is_v2(&self.run.rule_version)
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
    pub guests: Vec<GuestSummary>,
    pub audit: Vec<AuditEntry>,
    pub detail: Option<Box<MatchDetailResponse>>,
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
            guests: vec![],
            audit: vec![],
            detail: None,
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
        self.detail_fresh = false;
        self.slot = None;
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
            Change::Delete(..) | Change::Unbind(..) => self.tab == Tab::Players,
        }
    }
}

impl ZhenxinApp {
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
        if matches!(op, Op::Match(_)) {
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
            Change::Publish(id) => Op::Publish(id, reason),
            Change::Rollback(id) => Op::Rollback(id, reason),
            Change::Decision(game, decision) => Op::Decision(game, decision, reason),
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
                if let Some(f) = &mut self.admin_v2.focus {
                    f.diff = None;
                    let id = f.run.id.clone();
                    self.send_admin(Op::Inspect(id));
                } else if let Some(d) = &self.admin_v2.detail {
                    self.admin_v2.slot = None;
                    self.send_admin(Op::Match(Game(
                        d.match_data.platform_id.clone(),
                        d.match_data.game_id,
                    )));
                } else {
                    self.admin_tab(self.admin_v2.tab);
                }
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
                    "；数据已变更，请刷新并重新试算"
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
                    }
                    self.admin_v2.detail_fresh = false;
                }
                if self.admin_v2.tab == Tab::Reviews {
                    self.admin_v2.slot = None;
                }
                self.admin_feedback = Some((false, format!("{err}{hint}")));
                return;
            }
        };
        match reply {
            Reply::Runs(runs) => {
                self.admin_v2.runs = runs;
                self.admin_v2.runs_loaded = true;
            }
            Reply::Rules(rules) => {
                let cfg = rules
                    .iter()
                    .find(|r| r.active && is_v2(&r.id) && r.config.validate().is_ok())
                    .map(|r| r.config.clone())
                    .unwrap_or_default();
                self.admin_v2.load_rule(cfg, window, cx);
                self.admin_v2.rules = rules;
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
                self.admin_feedback =
                    Some((true, format!("已发布 {} · 正在同步正式榜与战绩", run.id)));
                // 名单返回后，按新批次统一刷新战绩；不要先用旧名单发战绩请求。
                self.roster.loading = true;
                self.runtime.send(AppCommand::RefreshRoster);
                self.admin_tab(Tab::Runs);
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
            serde_json::to_value(MatchOverrideRequest {
                manual_override: None,
                reason: reason.into()
            })
            .unwrap(),
            json!({"manualOverride": null, "reason": reason})
        );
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

        assert!(candidate_reply(run("queued"), Some("old-run")).is_ok());
        assert!(candidate_reply(run("queued"), Some(id)).is_err());
        assert!(candidate_reply(run("published"), None).is_err());
        let mut invalid = run("queued");
        invalid.parent_id = Some(id.into());
        assert!(candidate_reply(invalid, None).is_err());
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
}
