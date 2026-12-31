//! 管理工作台。所有评分、排名与判定差异直接展示服务端结果。
use crate::admin_v2::{
    editable_rule, fields, has_reason, stable_guest_puuid, unique_slot, Action, Change, Focus,
    Game, Tab, RULE_LABELS,
};
use crate::state::{LookupState, RatingWork, RosterState};
use crate::theme::{DensityMetrics, Palette};
use crate::ui::{badge_pill_sized, format_duration, format_timestamp, rating_work_badge};
use crate::views::match_detail::v3_settlement_text;
use crate::views::{action_btn, card, section_title, ActionCb, StrBoolCb, StrCb, StrPairCb};
use crate::ZhenxinApp;
use gpui::component::input::{Input, InputState};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, px, App, Div, ElementId, Entity, FontWeight, InteractiveElement as _, ParentElement as _,
    Stateful, StatefulInteractiveElement as _, Styled as _, Window,
};
use std::rc::Rc;
use zhenxin_core::{
    is_v3, rule_algorithm, ContributionQuality, MatchDetailResponse, ParticipantRatingDelta,
    PlayerProfile, RatingAlgorithm, RatingRun, RatingStatus, RunDiff, ScoringConfig,
};

type Dispatch = Rc<dyn Fn(Action, &mut Window, &mut App)>;
const PAGE_SIZE: usize = 12;
mod seasons;

struct Workbench<'a> {
    app: &'a ZhenxinApp,
    p: Palette,
    d: DensityMetrics,
    dispatch: Dispatch,
}

pub(crate) fn render(
    app: &ZhenxinApp,
    query_matches: bool,
    p: Palette,
    d: DensityMetrics,
    dispatch: Dispatch,
) -> Div {
    let ui = Workbench {
        app,
        p,
        d,
        dispatch,
    };
    let s = &app.admin_v2;
    let mut root = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(d.gap))
        .text_size(px(d.fs_sm))
        .text_color(p.text_primary);
    let mut bar = ui
        .row()
        .child(section_title("评分管理", p, d))
        .child(ui.badge(format!(
            "{} 人 · 计分 {}/{} 场",
            app.roster.players.len(),
            app.roster.valid_matches,
            app.roster.total_matches
        )));
    if !app.roster.run_id.is_empty() {
        bar = bar.child(ui.muted(format!(
            "本地名单批次 {} · {}",
            app.roster.run_id, app.roster.rule_version
        )));
    }
    if app.roster.from_offline_cache {
        bar = bar.child(ui.warn("离线名单快照，请联网刷新后核对身份"));
    }
    if app.roster.awaiting_rating_publication() {
        bar = bar.child(ui.muted("正在同步新的正式批次…"));
    }
    if !s.submitting && s.confirm.is_none() {
        bar = bar
            .when(!s.loading, |row| {
                row.child(ui.btn("adm-refresh", "刷新", Action::Refresh))
            })
            .child(ui.btn("adm-auth", "重新校验密钥", Action::Verify));
    }
    root = root.child(bar);
    if let Some(task) = app.roster.rating_task() {
        let label = match task.status.as_str() {
            "queued" => "已排队",
            "running" => "正在重算",
            "retrying" => "等待自动重试",
            "failed" => "重算失败",
            "idle" => "暂无任务",
            _ => "状态未知",
        };
        root = root.child(
            ui.panel(format!("自动重算 · {label}"))
                .child(ui.muted(format!(
                    "{} 项变更待处理 · 失败 {} 次",
                    task.pending_count, task.failures
                )))
                .when_some(task.last_success_at, |el, at| {
                    el.child(ui.muted(format!("上次发布：{}", format_timestamp(at))))
                })
                .when_some(task.error.as_ref(), |el, error| {
                    el.child(ui.warn(error.clone()))
                })
                .when(
                    task.status == "failed"
                        && !task.task_id.is_empty()
                        && app.server.connected
                        && !s.loading
                        && !s.submitting
                        && s.confirm.is_none(),
                    |el| {
                        el.child(ui.row().child(ui.primary(
                            "adm-retry-rating",
                            "重试自动重算",
                            Action::RetryRating(task.task_id.clone()),
                        )))
                    },
                ),
        );
    }
    if let Some((ok, msg)) = &app.admin_feedback {
        root = root.child(
            card(p, d)
                .py_2()
                .bg(if *ok { p.green_soft } else { p.red_soft })
                .text_color(if *ok { p.green } else { p.red })
                .child(msg.clone()),
        );
    }
    if s.submitting {
        return root.child(ui.panel("正在向服务端提交，请勿重复操作…"));
    }
    if let Some(change) = &s.confirm {
        return root.child(ui.confirmation(change));
    }
    let tabs = [
        (Tab::Runs, "历史试算"),
        (Tab::Rules, "评分规则"),
        (Tab::Seasons, "赛季管理"),
        (Tab::Reviews, "待审内战"),
        (Tab::Guests, "访客"),
        (Tab::Players, "名单与账号"),
        (Tab::Audit, "审计"),
    ];
    root = root.child(ui.row().children(
        tabs.into_iter().enumerate().map(|(i, (tab, label))| {
            ui.button(("adm-tab", i), label, Action::Go(tab), tab == s.tab)
        }),
    ));
    if s.loading {
        root = root.child(ui.muted("正在加载服务端数据…"));
        if s.focus.is_none() && s.detail.is_none() {
            return root;
        }
    }
    root.child(match s.tab {
        Tab::Runs => match &s.focus {
            Some(f) => ui.run(f),
            None => ui.runs(),
        },
        Tab::Rules => ui.rules(),
        Tab::Seasons => ui.seasons(),
        Tab::Reviews => match &s.detail {
            Some(d) => ui.detail(d),
            None => ui.reviews(),
        },
        Tab::Guests => ui.guests(),
        Tab::Players => ui.players(query_matches),
        Tab::Audit => ui.audit(),
    })
}

fn rule_text(c: &ScoringConfig) -> String {
    if c.algorithm == RatingAlgorithm::V3 {
        return format!("V3 第五版 · 最短时长 {} 秒", c.min_duration_secs);
    }
    let values = RULE_LABELS
        .iter()
        .zip(fields(c))
        .map(|(label, v)| format!("{label} {v}"))
        .collect::<Vec<_>>()
        .join(" · ");
    format!("V2 · {values}")
}

fn run_status(r: &RatingRun) -> &str {
    match r.status.as_str() {
        "queued" => "排队中",
        "running" => "试算中",
        "ready" => "待发布",
        "failed" => "试算失败",
        "stale" => "已失效",
        "published" if r.active => "当前正式榜",
        "published" => "历史发布",
        other => other,
    }
}

fn conflict_confirmation(
    detail: &MatchDetailResponse,
    decision: Option<bool>,
    automatic: bool,
) -> Option<&'static str> {
    has_reason(detail, "INGEST_CONFLICT").then_some(match (decision, automatic) {
        (Some(_), true) => "有未结的补传冲突。包含这次判定的批次自动发布后才会结束审核，原战报保留，不会被补传覆盖。",
        (Some(_), false) => "有未结的补传冲突。本次提交不会结束冲突审核；只有发布包含这次明确确认或排除的批次后才结束审核。原战报保留，不会被补传覆盖。",
        (None, _) => "有未结的补传冲突。恢复自动判定不会结束冲突审核，即使发布也是如此。原战报保留，不会被补传覆盖。",
    })
}

fn current_rating_status(detail: &MatchDetailResponse) -> &'static str {
    match detail.decision.status {
        RatingStatus::Rated => "当前已计分",
        RatingStatus::Review => "当前待审（未计分）",
        RatingStatus::Archived => "当前仅复盘",
    }
}

fn seat_rating(detail: &MatchDetailResponse, slot: i32) -> Option<&ParticipantRatingDelta> {
    let mut matches = detail.deltas.iter().filter(|d| d.participant_id == slot);
    let seat = matches.next()?;
    matches.next().is_none().then_some(seat)
}

fn ability_lines(
    seat: Option<&ParticipantRatingDelta>,
    quality: ContributionQuality,
    v3: bool,
) -> [String; 2] {
    let missing = || "—".to_owned();
    let score = |value: Option<i32>| value.map_or_else(missing, |n| n.to_string());
    let before = score(seat.and_then(|d| d.score_before));
    let after = score(seat.and_then(|d| d.score_after));
    let delta = seat
        .and_then(|d| d.delta)
        .map_or_else(missing, |n| format!("{n:+}"));
    let event = seat.and_then(|d| d.event.as_ref());
    let state = event.map_or_else(missing, |e| {
        format!(
            "μ {:.2} → {:.2} · σ {:.2} → {:.2}",
            e.mu_before, e.mu_after, e.sigma_before, e.sigma_after
        )
    });
    let summary = format!("展示分 {before} → {after} · 涨跌 {delta} · 能力事件 {state}");
    let fifth = event.and_then(|e| e.v3.as_ref());
    if v3 || fifth.is_some() {
        return [
            summary,
            fifth.map_or_else(
                || "服务端未提供 V3 结算明细".into(),
                |fifth| v3_settlement_text(fifth, quality).replace('\n', " · "),
            ),
        ];
    }
    let personal = event
        .filter(|_| quality != ContributionQuality::OutcomeOnly)
        .map_or_else(missing, |e| {
            format!(
                "{:+.2} 分 · 残差 {:+.3}",
                e.personal_delta, e.personal_residual
            )
        });
    let outcome = event.map_or_else(missing, |e| {
        format!(
            "{:+.2} 分 · 残差 {:+.3}",
            e.outcome_delta, e.outcome_residual
        )
    });
    [
        summary,
        format!("结算分项（未限幅、未取整）：个人 {personal}　胜负 {outcome}"),
    ]
}

impl Workbench<'_> {
    fn row(&self) -> Div {
        div().flex().items_center().flex_wrap().gap_2()
    }
    fn panel(&self, title: impl Into<String>) -> Div {
        card(self.p, self.d)
            .flex()
            .flex_col()
            .gap(px(self.d.gap))
            .child(section_title(title, self.p, self.d))
    }
    fn line(&self) -> Div {
        div()
            .border_t_1()
            .border_color(self.p.border)
            .pt_2()
            .flex()
            .flex_col()
            .gap_1()
    }
    fn muted(&self, text: impl Into<String>) -> Div {
        div()
            .text_color(self.p.text_secondary)
            .text_size(px(self.d.fs_xs))
            .child(text.into())
    }
    fn badge(&self, text: impl Into<String>) -> Div {
        badge_pill_sized(text, self.p.accent_soft, self.p.accent, self.d.fs_xs)
    }
    fn warn(&self, text: impl Into<String>) -> Div {
        badge_pill_sized(text, self.p.amber_soft, self.p.amber, self.d.fs_xs)
    }
    fn button(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<String>,
        action: Action,
        primary: bool,
    ) -> Stateful<Div> {
        let p = self.p;
        let dispatch = self.dispatch.clone();
        let (bg, fg, hover, border) = if primary {
            (p.accent, p.accent_fg, p.accent_hover, p.accent)
        } else {
            (p.bg_elevated, p.text_secondary, p.bg_hover, p.border)
        };
        action_btn(id, label, bg, fg, hover, border, self.d, move |w, cx| {
            dispatch(action.clone(), w, cx)
        })
    }
    fn btn(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<String>,
        action: Action,
    ) -> Stateful<Div> {
        self.button(id, label, action, false)
    }
    fn primary(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<String>,
        action: Action,
    ) -> Stateful<Div> {
        self.button(id, label, action, true)
    }
    fn page(&self, len: usize) -> usize {
        self.app
            .admin_v2
            .page
            .min(len.saturating_sub(1) / PAGE_SIZE)
    }
    fn pager(&self, len: usize) -> Div {
        let n = self.page(len);
        let count = len.div_ceil(PAGE_SIZE);
        self.row()
            .child(self.muted(format!("共 {len} 条")))
            .when(count > 1, |row| {
                row.when(n > 0, |r| {
                    r.child(self.btn("adm-prev", "上一页", Action::Page(n - 1)))
                })
                .child(self.muted(format!("{} / {count}", n + 1)))
                .when(n + 1 < count, |r| {
                    r.child(self.btn("adm-next", "下一页", Action::Page(n + 1)))
                })
            })
    }
    fn items<'a, T>(&self, all: &'a [T]) -> impl Iterator<Item = (usize, &'a T)> {
        all.iter()
            .enumerate()
            .skip(self.page(all.len()) * PAGE_SIZE)
            .take(PAGE_SIZE)
    }
    fn confirmation(&self, change: &Change) -> Div {
        let mut panel = self.panel("核对操作").child(change.label());
        let automatic = matches!(change, Change::Decision(..))
            && self
                .app
                .admin_v2
                .detail
                .as_deref()
                .is_some_and(|detail| self.app.automatic_review(detail));
        if let Change::Start(Some(cfg)) | Change::StartV3(cfg) = change {
            panel = panel.child(self.muted(rule_text(cfg)));
        }
        if matches!(
            change,
            Change::Start(_) | Change::StartV3(_) | Change::Publish(_) | Change::Rollback(_)
        ) {
            panel = panel.child(self.muted("此操作需要支持评分协议 3 的服务端。"));
        }
        if let Change::Season(change) = change {
            panel = self.season_confirmation(panel, change);
        }
        if let Change::Rollback(id) = change {
            if let Some(f) = self
                .app
                .admin_v2
                .focus
                .as_ref()
                .filter(|f| f.rollback_target(id))
            {
                panel = panel.child(self.muted(format!("目标规则 {}", f.run.rule_version)));
            }
        }
        if let Change::Publish(id) = change {
            if let Some(f) = self
                .app
                .admin_v2
                .focus
                .as_ref()
                .filter(|f| f.publishable(id))
            {
                if let (Some(base), Some(diff)) = (&f.run.parent_id, &f.diff) {
                    panel = panel
                        .child(self.muted(format!("基于批次 {base} · 规则 {}", f.run.rule_version)))
                        .child(self.summary(diff))
                        .child(self.differences(diff));
                }
            }
            panel = panel.child(self.warn("确认后将切换正式榜，所有客户端都会同步。"));
        } else if automatic {
            panel = panel
                .child(self.muted("提交后由服务端自动重算并发布。发布前，正式榜仍使用当前评分。"));
        } else if change.requires_reason() && !matches!(change, Change::Season(_)) {
            panel = panel.child(
                self.muted("仅提交候选，不会切换正式榜。请在历史试算中核对差异并单独发布。"),
            );
        }
        if let Some(detail) = &self.app.admin_v2.detail {
            match change {
                Change::Decision(_, decision) => {
                    if let Some(notice) = conflict_confirmation(detail, *decision, automatic) {
                        panel = panel.child(div().text_color(self.p.amber).child(notice));
                    }
                }
                Change::Identity(_, slot, ..) => {
                    if let Some(p) = detail
                        .match_data
                        .participants
                        .iter()
                        .find(|p| p.participant_id == *slot)
                    {
                        panel = panel.child(self.muted(format!(
                            "原始账号：{}#{} · PUUID {}",
                            p.game_name, p.tag_line, p.puuid
                        )));
                    }
                    if has_reason(detail, "INGEST_CONFLICT") {
                        panel = panel
                            .child(self.muted("身份纠正不会结束补传冲突审核，也不会覆盖原战报。"));
                    }
                }
                _ => {}
            }
        }
        if matches!(change, Change::Delete(..) | Change::Unbind(..)) {
            panel = panel.child(self.muted("仅提交待发布变更，请试算、核对差异后手动发布。"));
        }
        if change.requires_reason() {
            panel = panel.child(Input::new(&self.app.admin_v2.reason).h(px(self.d.input_h)));
        }
        let label = match change {
            Change::Publish(_) => "确认发布",
            Change::Rollback(_) => "生成回退候选",
            Change::Start(_) | Change::StartV3(_) => "确认试算",
            Change::Season(change) => Self::season_confirmation_label(change),
            Change::Delete(..) => "确认删除",
            Change::Unbind(..) => "确认解绑",
            Change::Decision(..) if automatic => "提交自动重算",
            _ => "提交候选",
        };
        panel.child(
            self.row()
                .child(self.btn("adm-cancel", "取消", Action::Cancel))
                .child(self.primary("adm-confirm", label, Action::Confirm)),
        )
    }
    fn runs(&self) -> Div {
        if !self.app.admin_v2.runs_loaded {
            return self.panel("未取得批次列表，请先刷新核实");
        }
        let runs = &self.app.admin_v2.runs;
        self.panel("历史试算与发布")
            .child(
                self.muted(
                    "服务端会合并待发布的名单和对局修订。V3 快捷试算沿用生效规则的最短时长；如需调整，请使用评分规则草稿。",
                ),
            )
            .child(
                self.row()
                    .child(self.primary(
                        "adm-start",
                        "创建历史试算",
                        Action::Ask(Change::Start(None)),
                    ))
                    .child(self.btn(
                        "adm-start-v3",
                        "试算 V3 第五版",
                        Action::PrepareV3,
                    ))
                    .child(self.pager(runs.len())),
            )
            .children(self.items(runs).map(|(i, r)| {
                self.line()
                    .child(
                        self.row()
                            .child(self.badge(run_status(r)))
                            .child(format_timestamp(r.created_at))
                            .child(r.rule_version.clone())
                            .child(self.btn(
                                ("adm-run", i),
                                "查看批次",
                                Action::Inspect(r.id.clone()),
                            )),
                    )
                    .child(self.muted(format!("{} · {}", r.id, r.reason)))
            }))
    }
    fn run(&self, f: &Focus) -> Div {
        let r = &f.run;
        let mut panel = self
            .panel("批次详情")
            .child(
                self.row()
                    .child(self.btn("adm-back", "返回批次列表", Action::Go(Tab::Runs)))
                    .child(self.badge(run_status(r)))
                    .child(format_timestamp(r.created_at))
                    .child(r.rule_version.clone()),
            )
            .child(self.muted(format!(
                "批次 {} · 基于 {}",
                r.id,
                r.parent_id.as_deref().unwrap_or("初始快照")
            )))
            .child(r.reason.clone());
        if let Some(err) = &r.error {
            panel = panel.child(div().text_color(self.p.red).child(err.clone()));
        }
        if rule_algorithm(&r.rule_version).is_none() {
            return panel.child(self.warn("仅 V2 和 V3 批次支持发布与回退。V1 历史快照只读。"));
        }
        if f.pending() {
            return panel
                .child(self.muted("服务端正在处理，完成后自动加载差异。离开本页不会取消任务。"));
        }
        if matches!(r.status.as_str(), "failed" | "stale") {
            return panel.child(self.muted("此批次不能发布。请核实数据与规则后返回列表重新试算。"));
        }
        if f.rollback_target(&r.id) && !self.app.admin_v2.loading {
            panel = panel.child(
                self.row()
                    .child(self.btn(
                        "adm-rollback",
                        "生成回退候选",
                        Action::Ask(Change::Rollback(r.id.clone())),
                    ))
                    .child(self.muted(
                        "有新增战报或未决变更时，按最新已批准输入重放目标规则。回退候选须另行发布。",
                    )),
            );
        }
        if let Some(diff) = &f.diff {
            panel = panel
                .child(self.summary(diff))
                .child(self.differences(diff));
            if r.status == "ready" && !diff.seasons.is_empty() {
                panel = panel.child(self.muted("不发布即可保留当前正式榜。离开此页不会删除候选。"));
            }
            if f.publishable(&r.id) {
                panel = panel.child(self.row().child(self.primary(
                    "adm-publish",
                    "核对并发布",
                    Action::Ask(Change::Publish(r.id.clone())),
                )));
            } else if r.status == "ready" && is_v3(&r.rule_version) && diff.v3.is_none() {
                panel = panel.child(self.warn("缺少 V3 覆盖数据，请刷新此批次后核对。"));
            }
        } else if !f.can_preview() {
            panel = panel.child(self.muted("此历史快照无可比较的前序批次。"));
        } else if !self.app.admin_v2.loading {
            panel = panel.child(self.muted("未取得差异，请刷新此批次。"));
        }
        panel
    }
    fn summary(&self, d: &RunDiff) -> Div {
        let counts = self
            .row()
            .child(self.badge(format!(
                "计分场次 {} → {}",
                d.before_matches, d.after_matches
            )))
            .child(self.badge(format!("上榜人数 {} → {}", d.before_ranked, d.after_ranked)))
            .child(self.muted(format!(
                "{} 名玩家变化 · {} 场对局变化",
                d.players.len(),
                d.matches.len()
            )))
            .when_some(v3_coverage_text(d), |row, text| row.child(self.muted(text)));
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(counts)
            .when(!d.seasons.is_empty(), |p| p.child(self.season_diff(d)))
    }
    fn differences(&self, d: &RunDiff) -> Div {
        let len = d.players.len() + d.matches.len();
        let start = self.page(len) * PAGE_SIZE;
        let rank = |n: Option<usize>| n.map_or_else(|| "未上榜".to_string(), |v| format!("#{v}"));
        let rated = |yes: bool| if yes { "计分" } else { "未计分" };
        let mut list = div().flex().flex_col().gap_2().child(self.pager(len));
        if len == 0 {
            return list.child(self.muted("服务端未报告玩家或对局差异。"));
        }
        for i in start..(start + PAGE_SIZE).min(len) {
            if let Some(c) = d.players.get(i) {
                let delta = i64::from(c.after_score) - i64::from(c.before_score);
                let row = self
                    .row()
                    .child(c.display_name.clone())
                    .when(c.identity_changed, |r| r.child(self.warn("身份变更")))
                    .child(self.badge(format!("{} → {}", rank(c.before_rank), rank(c.after_rank))))
                    .child(format!(
                        "{} → {} 分（{delta:+}）",
                        c.before_score, c.after_score
                    ));
                let mut details = format!(
                    "场次 {} → {} · MVP {} → {} · SVP {} → {}",
                    c.before_games,
                    c.after_games,
                    c.before_mvp,
                    c.after_mvp,
                    c.before_svp,
                    c.after_svp
                );
                if d.v3.is_some() || c.before_streak_points != c.after_streak_points {
                    details.push_str(&format!(
                        " · 连胜奖励 {} → {} 分",
                        c.before_streak_points, c.after_streak_points
                    ));
                }
                list = list.child(self.line().child(row).child(self.muted(details)));
            } else {
                let m = &d.matches[i - d.players.len()];
                list = list.child(
                    self.line()
                        .child(
                            self.row()
                                .child(format!("{} / {}", m.platform_id, m.game_id))
                                .child(self.badge(format!(
                                    "{} → {}",
                                    rated(m.was_rated),
                                    rated(m.is_rated)
                                ))),
                        )
                        .child(self.muted(&m.reason)),
                );
            }
        }
        list
    }
}

fn v3_coverage_text(diff: &RunDiff) -> Option<String> {
    let v3 = diff.v3.as_ref()?;
    Some(format!(
        "V3 候选覆盖：计分 {} 场 · 时间线 {} 场 · 控制 {} 场 · 仅胜负 {} 场 · 末段扣分 {} 次",
        v3.rated, v3.timeline, v3.control, v3.outcome_only, v3.late_penalties,
    ))
}

impl Workbench<'_> {
    fn rules(&self) -> Div {
        let s = &self.app.admin_v2;
        let rules = &s.rules;
        if rules.is_empty() {
            return self.panel("未取得规则版本，请刷新后再编辑");
        }
        let v3 = s.draft_algorithm() == RatingAlgorithm::V3;
        let inputs = RULE_LABELS
            .into_iter()
            .take(if v3 { 1 } else { RULE_LABELS.len() })
            .zip(&s.inputs)
            .map(|(label, input)| cfg_field(label, input, 106.0, self.p, self.d));
        let controls = self
            .row()
            .child(self.primary(
                "adm-draft",
                if v3 {
                    "按 V3 第五版试算"
                } else {
                    "按 V2 试算"
                },
                Action::EditRun,
            ))
            .child(self.btn(
                "adm-default",
                "填入 V2 默认值",
                Action::LoadRule(ScoringConfig::default()),
            ))
            .child(self.btn(
                "adm-default-v3",
                "填入 V3 第五版默认值",
                Action::LoadRule(ScoringConfig::v3()),
            ));
        let versions = self.items(rules).map(|(i, r)| {
            let mut line = self
                .row()
                .child(r.id.clone())
                .when(r.active, |el| el.child(self.badge("当前生效")));
            if rule_algorithm(&r.id).is_none() {
                let legacy = format!(
                    "历史时长门槛 {} 秒 · 名单 {} 人 · 展示基准 {}",
                    r.config.min_duration_secs, r.config.min_roster_matches, r.config.display_base
                );
                return self
                    .line()
                    .child(line.child(self.warn("历史规则只读")))
                    .child(self.muted(legacy));
            }
            if !editable_rule(r) {
                return self
                    .line()
                    .child(line.child(self.warn("规则配置无效，不可载入")));
            }
            line = line.child(self.btn(
                ("adm-load-rule", i),
                "填入草稿",
                Action::LoadRule(r.config.clone()),
            ));
            self.line()
                .child(line)
                .child(self.muted(rule_text(&r.config)))
        });
        let help = if v3 {
            "仅可调整最短时长。胜负决定涨跌方向，基础贡献调节同队分配；连胜奖励独立。"
        } else {
            "胜负上下限填 0.30 至 0.50 的小数。胜负份额取决于赛前均衡度、历史和重复阵容。"
        };
        self.panel(if v3 {
            "V3 第五版规则草稿"
        } else {
            "V2 规则草稿"
        })
        .child(self.muted("自动认定名单门槛为两边各 3 人，时长至少 420 秒。"))
        .child(self.muted(help))
        .child(self.muted("试算不会切换正式榜。刷新会重新载入当前生效规则。"))
        .child(self.row().children(inputs))
        .child(controls)
        .child(section_title("规则版本", self.p, self.d))
        .child(self.pager(rules.len()))
        .children(versions)
    }
    fn reviews(&self) -> Div {
        let s = &self.app.admin_v2;
        self.panel("待审内战")
            .child(self.muted("列表包含资格待审、历史变更待发布及补传冲突。已提交的对局可能暂留此列表，请打开对局查看状态。"))
            .child(
                self.row()
                    .child(cfg_field("大区", &s.platform, 98., self.p, self.d))
                    .child(cfg_field("对局 ID", &s.game, 166., self.p, self.d))
                    .child(self.btn("adm-find", "查找对局", Action::Find)),
            )
            .child(self.pager(s.reviews.len()))
            .when(s.reviews.is_empty(), |el| {
                el.child(self.muted("暂无待审记录，也可以按大区与 ID 核对其他对局。"))
            })
            .children(self.items(&s.reviews).map(|(i, r)| {
                let key = Game(r.platform_id.clone(), r.game_id);
                let interval = r
                    .minutes_apart
                    .map(|m| format!(" · 相隔 {m} 分钟"))
                    .unwrap_or_default();
                self.line()
                    .child(
                        self.row()
                            .child(format!("{} / {}", key.0, key.1))
                            .child(self.muted(format_timestamp(r.game_creation_ms)))
                            .child(self.btn(("adm-review", i), "核对参赛者", Action::Open(key))),
                    )
                    .child(self.muted(format!(
                        "蓝方 {} 人 · 红方 {} 人 · 相邻内战重合 {} 人{interval} · {}",
                        r.blue_roster, r.red_roster, r.overlap, r.reason
                    )))
            }))
    }
    fn detail(&self, d: &MatchDetailResponse) -> Div {
        let m = &d.match_data;
        let key = Game(m.platform_id.clone(), m.game_id);
        let automatic = self.app.automatic_review(d);
        let conflict = has_reason(d, "INGEST_CONFLICT");
        let choices = [
            (Some(true), "确认内战"),
            (Some(false), "排除计分"),
            (None, "恢复自动判定"),
        ];
        let buttons = choices
            .into_iter()
            .enumerate()
            .filter(|(_, (v, _))| d.season_id != Some(0) || *v != Some(true))
            .filter(|(_, (v, _))| !automatic || !conflict || v.is_some())
            .map(|(i, (v, label))| {
                self.btn(
                    ("adm-decision", i),
                    label,
                    Action::Ask(Change::Decision(key.clone(), v)),
                )
            });
        let hint = "确认内战只确认归属，不绕过模式、时长、5v5 或身份校验。下方为服务端当前快照；此处不会展示待发布判定或身份，发布前请核对试算差异。";
        let status = current_rating_status(d);
        let stored_override = match d.manual_override {
            Some(true) => "当前判定：人工确认",
            Some(false) => "当前判定：人工排除",
            None => "当前判定：自动",
        };
        let pending = has_reason(d, "PENDING_HISTORY");
        let work = RatingWork::for_match(
            d.auto_recalculation.as_ref(),
            self.app.roster.rating_task(),
            pending,
        );
        let automatic_work = matches!(work, Some(RatingWork::Recalculating | RatingWork::Failed));
        let can_edit = self.app.admin_v2.detail_fresh
            && !self.app.admin_v2.loading
            && self
                .app
                .roster
                .matches_publication(&d.run_id, &d.rule_version, d.roster_revision);
        let mut panel = self
            .panel(format!("核对内战 · {} / {}", key.0, key.1))
            .child(
                self.row()
                    .child(self.btn("adm-back-reviews", "返回待审列表", Action::Go(Tab::Reviews)))
                    .child(format_timestamp(m.game_creation_ms))
                    .child(format_duration(m.game_duration))
                    .child(format!(
                        "{} · {} · 队列 {}",
                        m.game_mode, m.game_type, m.queue_id
                    )),
            )
            .child(
                self.row()
                    .when(!automatic_work || d.decision.status != RatingStatus::Review, |row| row.child(self.badge(status)))
                    .when(automatic_work, |row| row.children(work.map(|work| self.warn(work.label()))))
                    .when(pending, |row| row.child(self.warn("历史变更待发布")))
                    .when(conflict, |row| row.child(self.warn("补传冲突待审核 · 原战报保留")))
                    .child(self.muted(stored_override))
                    .child(self.badge(format!(
                        "蓝方 {} 人 · 红方 {} 人",
                        d.decision.blue_roster, d.decision.red_roster
                    )))
            )
            .child(self.muted(format!("快照批次：{}", d.run_id)))
            .child(self.muted(super::match_detail::rating_explanation(&d.decision)))
            .when(conflict, |panel| {
                panel.child(self.muted(if automatic {
                    "请明确确认内战或排除计分。包含该判定的批次自动发布后才会结束冲突审核，原战报不会被覆盖。"
                } else {
                    "请明确确认内战或排除计分，并发布包含该判定的批次，才会结束本次补传冲突审核。恢复自动判定或纠正身份都不会结束审核；补传不会覆盖原战报。"
                }))
            })
            .when(pending, |panel| {
                panel.child(self.muted("再次提交相同判定项或同一槽位的身份，会替换该项尚未发布的选择。"))
            })
            .child(self.muted(hint))
            .when(can_edit && !automatic_work, |panel| panel.child(self.row().children(buttons)))
            .when(!self.app.admin_v2.loading && !can_edit, |panel| {
                panel.child(self.warn("请先刷新对局、核实待发布状态，再继续操作。"))
            });
        for (i, p) in m.participants.iter().enumerate() {
            let slot = p.participant_id;
            let team = match p.team_id {
                100 => "蓝方",
                200 => "红方",
                _ => "未知队伍",
            };
            let open = self.app.admin_v2.slot == Some(slot);
            let editable_slot = unique_slot(d, slot);
            let seat = if editable_slot {
                seat_rating(d, slot)
            } else {
                None
            };
            let identity = seat
                .map(|a| {
                    format!(
                        "{} · {}",
                        a.display_name.as_deref().unwrap_or("未绑定名单"),
                        a.subject_id
                    )
                })
                .unwrap_or_else(|| "暂无已发布身份".to_string());
            let [ability, breakdown] = ability_lines(
                seat,
                d.decision.contribution_quality,
                is_v3(&d.rule_version),
            );
            let mut line = self
                .line()
                .child(
                    self.row()
                        .child(self.badge(format!("{team} · 槽位 {slot}")))
                        .child(format!("{}#{}", p.game_name, p.tag_line))
                        .when(seat.is_some_and(|d| !d.is_roster_member), |row| {
                            row.child(self.badge("访客"))
                        })
                        .child(self.muted(format!(
                            "英雄 {} · {}/{}/{}",
                            p.champion_id, p.kills, p.deaths, p.assists
                        )))
                        .when((can_edit || open) && editable_slot, |row| {
                            row.child(self.btn(
                                ("adm-slot", i),
                                if open { "收起" } else { "纠正身份" },
                                Action::Slot(key.clone(), slot),
                            ))
                        })
                        .when(!editable_slot, |row| {
                            row.child(self.warn("槽位无效或不唯一"))
                        }),
                )
                .child(self.muted(identity))
                .when(d.season_id != Some(0), |line| {
                    line.child(self.muted(ability)).child(self.muted(breakdown))
                });
            if open {
                line = line
                    .child(self.muted(format!("原始账号 PUUID：{}", p.puuid)))
                    .child(self.identities(&key, slot));
            }
            panel = panel.child(line);
        }
        panel
    }
    fn identities(&self, key: &Game, slot: i32) -> Div {
        let guests = &self.app.admin_v2.guests;
        let players = &self.app.roster.players;
        let choose = |subject: Option<String>, label: String| {
            Action::Ask(Change::Identity(key.clone(), slot, subject, label))
        };
        let mut list = div()
            .p_2()
            .rounded(px(self.d.radius))
            .bg(self.p.bg_elevated)
            .flex()
            .flex_col()
            .gap_2()
            .child(self.muted(
                "仅修正本局，不改长期绑定。可选身份来自正式名单和已结算的稳定访客；每局同一身份只能占用一个槽位，请在试算中核对。",
            ))
            .child(
                self.row()
                    .child(self.btn(
                        "adm-temp",
                        "本局临时访客",
                        choose(Some("temporary".into()), "指定临时访客".into()),
                    ))
                    .child(self.btn(
                        "adm-reset",
                        "恢复账号归属",
                        choose(None, "恢复账号归属".into()),
                    )),
            );
        if self.app.admin_v2.loading {
            return list.child(self.muted("正在核对可选身份…"));
        }
        let len = players.len() + guests.len();
        let start = self.page(len) * PAGE_SIZE;
        list = list.child(self.pager(len));
        for i in start..(start + PAGE_SIZE).min(len) {
            let (id, name) = if let Some(p) = players.get(i) {
                (p.id.clone(), format!("名单 · {}", p.display_name))
            } else {
                let g = &guests[i - players.len()];
                (g.subject_id.clone(), format!("访客 · {}", g.account_label))
            };
            let label = format!("指定 {name} · {id}");
            list = list.child(
                self.row()
                    .child(self.btn(("adm-subject", i), name, choose(Some(id.clone()), label)))
                    .child(self.muted(id)),
            );
        }
        list
    }
    fn guests(&self) -> Div {
        let guests = &self.app.admin_v2.guests;
        let help = "访客按稳定账号累计能力，不进入公开榜。满 3 场建议核实；已有名单玩家可查找后绑定，新玩家请在名单页补录。";
        self.panel("访客与补录")
            .child(self.muted(help))
            .child(self.pager(guests.len()))
            .children(self.items(guests).map(|(i, g)| {
                let row = self
                    .row()
                    .child(g.account_label.clone())
                    .child(self.badge(format!("{} 场 · {} 分", g.games_count, g.display_score)))
                    .when(g.games_count >= 3, |r| r.child(self.warn("建议补录")))
                    .when(stable_guest_puuid(&g.subject_id).is_some(), |r| {
                        r.child(self.btn(
                            ("adm-guest", i),
                            "查找并关联名单",
                            Action::Guest(g.account_label.clone(), g.subject_id.clone()),
                        ))
                    });
                self.line().child(row).child(self.muted(&g.subject_id))
            }))
    }
    fn audit(&self) -> Div {
        let items = &self.app.admin_v2.audit;
        self.panel("操作审计")
            .child(self.pager(items.len()))
            .children(self.items(items).map(|(_, entry)| {
                self.line()
                    .child(
                        self.row()
                            .child(format_timestamp(entry.created_at))
                            .child(self.badge(&entry.role))
                            .child(entry.action.clone()),
                    )
                    .child(self.muted(&entry.reason))
            }))
    }
    fn players(&self, query_matches: bool) -> Div {
        let app = self.app;
        let lookup = self.dispatch.clone();
        let select = self.dispatch.clone();
        let save = self.dispatch.clone();
        let bind = self.dispatch.clone();
        let delete = self.dispatch.clone();
        let cb = AdminCallbacks {
            on_lookup_riot: Rc::new(move |w, cx| lookup(Action::Lookup, w, cx)),
            on_select_player: Rc::new(move |pid, w, cx| select(Action::Select(pid), w, cx)),
            on_update_player: Rc::new(move |pid, w, cx| save(Action::Save(pid), w, cx)),
            on_bind_account: Rc::new(move |pid, main, w, cx| bind(Action::Bind(pid, main), w, cx)),
            on_unbind_account: self.dispatch.clone(),
            on_delete_player: Rc::new(move |pid, name, w, cx| {
                delete(Action::Ask(Change::Delete(pid, name)), w, cx)
            }),
        };
        let inputs = AdminInputs {
            riot_query: &app.admin_riot_query,
            edit_name: &app.admin_edit_name,
            edit_note: &app.admin_edit_note,
        };
        let mut body = div().flex().flex_col().gap_2().child(self.muted(
            if app.roster.supports_auto_recalculation() {
                "新增玩家和绑定账号会自动重算。删除、解绑和身份修正仍需试算并手动发布。"
            } else {
                "名单或绑定影响历史计分时，请创建试算并核对身份变更，发布后同步正式榜。"
            },
        ));
        if let Some(guest) = &app.admin_v2.expected_guest {
            body = body.child(
                self.row()
                    .child(self.muted(format!("正在核对 {guest}")))
                    .child(self.btn("adm-clear-guest", "退出访客核对", Action::ClearGuest)),
            );
            if app.admin_lookup.result.is_some() && !app.admin_guest_matches() {
                body = body.child(self.warn("查找结果与访客的 PUUID 不同，已阻止绑定。"));
            }
        }
        body.child(render_players_card(
            &app.roster,
            app.admin_selected_player_id.as_deref(),
            &app.search_keyword,
            &app.admin_lookup,
            query_matches && app.admin_guest_matches(),
            &inputs,
            self.p,
            self.d,
            &cb,
        ))
    }
}

struct AdminInputs<'a> {
    riot_query: &'a Entity<InputState>,
    edit_name: &'a Entity<InputState>,
    edit_note: &'a Entity<InputState>,
}
struct AdminCallbacks {
    on_lookup_riot: ActionCb,
    on_select_player: StrCb,
    on_update_player: StrCb,
    on_bind_account: StrBoolCb,
    on_unbind_account: Dispatch,
    on_delete_player: StrPairCb,
}
#[allow(clippy::too_many_arguments)]
fn render_players_card(
    roster: &RosterState,
    selected_player_id: Option<&str>,
    search_keyword: &str,
    lookup: &LookupState,
    lookup_query_matches: bool,
    inputs: &AdminInputs<'_>,
    palette: Palette,
    density: DensityMetrics,
    cb: &AdminCallbacks,
) -> Div {
    let on_lookup = cb.on_lookup_riot.clone();
    let badge_fs = (density.fs_xs - 0.5).max(10.0);
    let lookup_work = lookup
        .result
        .as_ref()
        .filter(|_| lookup_query_matches)
        .and_then(|account| roster.enrollment_status(account.puuid.trim()));
    let can_commit_lookup =
        !lookup.loading && lookup.result.is_some() && lookup_query_matches && lookup_work.is_none();
    let kw = search_keyword.trim().to_lowercase();
    let players: Vec<&PlayerProfile> = roster
        .players
        .iter()
        .filter(|p| {
            if kw.is_empty() {
                return true;
            }
            if p.display_name.to_lowercase().contains(&kw) || p.note.to_lowercase().contains(&kw) {
                return true;
            }
            p.accounts.iter().any(|a| {
                format!("{}#{}", a.game_name, a.tag_line)
                    .to_lowercase()
                    .contains(&kw)
            })
        })
        .collect();

    let mut box_div = card(palette, density)
        .flex()
        .flex_col()
        .gap(px(density.gap))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap_2()
                .child(section_title("玩家与多账号管理", palette, density))
                .child(badge_pill_sized(
                    format!("匹配 {} 人", players.len()),
                    palette.bg_elevated,
                    palette.text_secondary,
                    badge_fs,
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .text_size(px(density.fs_xs))
                        .text_color(palette.text_muted)
                        .child("绑定新账号:"),
                )
                .child(
                    div()
                        .w(px(240.0))
                        .child(Input::new(inputs.riot_query).h(px(density.input_h))),
                )
                .child({
                    let lookup_loading = lookup.loading;
                    action_btn(
                        "adm-lookup-btn",
                        if lookup_loading {
                            "查找中..."
                        } else {
                            "LCU 查找"
                        },
                        palette.bg_elevated,
                        palette.text_secondary,
                        palette.bg_hover,
                        palette.border,
                        density,
                        move |w, cx| {
                            if !lookup_loading {
                                on_lookup(w, cx);
                            }
                        },
                    )
                }),
        );

    if let Some(snap) = &lookup.result {
        let status_prefix = if lookup_query_matches {
            "已定位待绑定账号"
        } else {
            "未通过核对，请检查查询内容与访客身份"
        };
        box_div = box_div.child(
            div()
                .text_size(px(density.fs_xs))
                .text_color(if lookup_query_matches {
                    palette.green
                } else {
                    palette.amber
                })
                .child(format!(
                    "{status_prefix}: {} · PUUID {}",
                    snap.full_name(),
                    snap.puuid
                )),
        );
    }
    if let Some(work) = lookup_work {
        box_div = box_div.child(rating_work_badge(work, palette, badge_fs));
    }
    if let Some(err) = &lookup.error {
        box_div = box_div.child(
            div()
                .text_size(px(density.fs_xs))
                .text_color(palette.red)
                .child(err.to_string()),
        );
    }

    if players.is_empty() {
        return box_div.child(
            div()
                .py_4()
                .text_size(px(density.fs_sm))
                .text_color(palette.text_muted)
                .child("暂无匹配的名单玩家"),
        );
    }

    let list = div()
        .rounded(px(density.radius))
        .border_1()
        .border_color(palette.border)
        .overflow_hidden()
        .children(players.into_iter().enumerate().map(|(idx, p)| {
            let selected = selected_player_id == Some(p.id.as_str());
            render_admin_player_row(
                idx,
                p,
                selected,
                can_commit_lookup,
                inputs,
                palette,
                density,
                cb,
            )
        }));
    box_div.child(list)
}

#[allow(clippy::too_many_arguments)]
fn render_admin_player_row(
    idx: usize,
    p: &PlayerProfile,
    selected: bool,
    can_commit_lookup: bool,
    inputs: &AdminInputs<'_>,
    palette: Palette,
    density: DensityMetrics,
    cb: &AdminCallbacks,
) -> Div {
    let pid_sel = p.id.clone();
    let on_sel = cb.on_select_player.clone();
    let badge_fs = (density.fs_xs - 0.5).max(10.0);

    let header = div()
        .id(("adm-player-row", idx))
        .px_3()
        .py(px(density.row_py))
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .cursor_pointer()
        .bg(if selected {
            palette.accent_soft
        } else {
            palette.bg_card
        })
        .hover(|s| s.bg(palette.bg_hover))
        .on_click(move |_, w, cx| on_sel(pid_sel.clone(), w, cx))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(density.fs_sm))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child(p.display_name.clone()),
                )
                .when(!p.note.is_empty(), |el| {
                    el.child(badge_pill_sized(
                        p.note.clone(),
                        palette.bg_elevated,
                        palette.text_muted,
                        badge_fs,
                    ))
                })
                .child(badge_pill_sized(
                    format!("{} 账号", p.accounts.len()),
                    palette.bg_elevated,
                    palette.text_secondary,
                    badge_fs,
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .text_size(px(density.fs_sm))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.accent)
                        .child(format!("{} 分", p.rating.display_score)),
                )
                .child(
                    div()
                        .text_size(px(density.fs_xs))
                        .text_color(palette.text_muted)
                        .child(if selected { "收起" } else { "管理" }),
                ),
        );

    let mut container = div()
        .border_t_1()
        .border_color(palette.border)
        .child(header);
    if !selected {
        return container;
    }

    let pid_update = p.id.clone();
    let on_update = cb.on_update_player.clone();
    let pid_bind_main = p.id.clone();
    let on_bind_main = cb.on_bind_account.clone();
    let pid_bind_sub = p.id.clone();
    let on_bind_sub = cb.on_bind_account.clone();
    let pid_del = p.id.clone();
    let pname_del = p.display_name.clone();
    let on_del = cb.on_delete_player.clone();

    let mut detail = div()
        .px_3()
        .py_3()
        .bg(palette.bg_elevated)
        .border_t_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .gap(px(density.gap))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(cfg_field(
                    "显示名",
                    inputs.edit_name,
                    160.0,
                    palette,
                    density,
                ))
                .child(cfg_field("备注", inputs.edit_note, 180.0, palette, density))
                .child(action_btn(
                    ("adm-save-player", idx),
                    "保存信息",
                    palette.accent,
                    palette.accent_fg,
                    palette.accent_hover,
                    palette.accent,
                    density,
                    move |w, cx| on_update(pid_update.clone(), w, cx),
                )),
        );

    if !p.accounts.is_empty() {
        let accounts = div()
            .flex()
            .flex_col()
            .gap_1()
            .children(p.accounts.iter().enumerate().map(|(ai, acc)| {
                let puuid_unb = acc.puuid.clone();
                let label = format!(
                    "{} · {}#{} · {}",
                    p.display_name, acc.game_name, acc.tag_line, acc.platform_id
                );
                let pid_unb = p.id.clone();
                let on_unb = cb.on_unbind_account.clone();
                div()
                    .px_2()
                    .py(px(if density.is_compact { 4.0 } else { 6.0 }))
                    .rounded(px(density.radius))
                    .bg(palette.bg_card)
                    .border_1()
                    .border_color(palette.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .flex_wrap()
                            .min_w_0()
                            .child(badge_pill_sized(
                                if acc.is_primary { "主号" } else { "小号" },
                                if acc.is_primary {
                                    palette.accent_soft
                                } else {
                                    palette.bg_elevated
                                },
                                if acc.is_primary {
                                    palette.accent
                                } else {
                                    palette.text_secondary
                                },
                                badge_fs,
                            ))
                            .child(
                                div()
                                    .text_size(px(density.fs_sm))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child(format!("{}#{}", acc.game_name, acc.tag_line)),
                            )
                            .child(
                                div()
                                    .text_size(px(density.fs_xs))
                                    .text_color(palette.text_muted)
                                    .child(acc.platform_id.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(density.fs_xs))
                                    .text_color(palette.text_muted)
                                    .child(acc.puuid.clone()),
                            ),
                    )
                    .child(action_btn(
                        ("adm-unbind", idx * 100 + ai),
                        "解绑",
                        palette.red_soft,
                        palette.red,
                        palette.bg_hover,
                        palette.red,
                        density,
                        move |w, cx| {
                            on_unb(
                                Action::Ask(Change::Unbind(
                                    puuid_unb.clone(),
                                    pid_unb.clone(),
                                    label.clone(),
                                )),
                                w,
                                cx,
                            )
                        },
                    ))
            }));
        detail = detail.child(accounts);
    }

    detail = detail.child(
        div()
            .flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(action_btn(
                ("adm-bind-main", idx),
                "绑定查找到的账号（设主号）",
                if can_commit_lookup {
                    palette.accent_soft
                } else {
                    palette.bg_elevated
                },
                if can_commit_lookup {
                    palette.accent
                } else {
                    palette.text_muted
                },
                if can_commit_lookup {
                    palette.bg_hover
                } else {
                    palette.bg_elevated
                },
                if can_commit_lookup {
                    palette.accent
                } else {
                    palette.border
                },
                density,
                move |w, cx| on_bind_main(pid_bind_main.clone(), true, w, cx),
            ))
            .child(action_btn(
                ("adm-bind-sub", idx),
                "绑定查找到的账号（小号）",
                palette.bg_elevated,
                if can_commit_lookup {
                    palette.text_secondary
                } else {
                    palette.text_muted
                },
                if can_commit_lookup {
                    palette.bg_hover
                } else {
                    palette.bg_elevated
                },
                palette.border,
                density,
                move |w, cx| on_bind_sub(pid_bind_sub.clone(), false, w, cx),
            ))
            .child(action_btn(
                ("adm-del-player", idx),
                "删除玩家",
                palette.red_soft,
                palette.red,
                palette.bg_hover,
                palette.red,
                density,
                move |w, cx| on_del(pid_del.clone(), pname_del.clone(), w, cx),
            )),
    );

    container = container.child(detail);
    container
}

fn cfg_field(
    label: &'static str,
    input: &Entity<InputState>,
    width_px: f32,
    palette: Palette,
    density: DensityMetrics,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(
            div()
                .text_size(px(density.fs_xs))
                .text_color(palette.text_muted)
                .child(label),
        )
        .child(
            div()
                .w(px(width_px))
                .child(Input::new(input).h(px(density.input_h))),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conflict_notice_requires_explicit_decision_and_publication() {
        let mut detail = MatchDetailResponse::default();
        detail.decision.reason_codes.push("PENDING_HISTORY".into());
        assert!(conflict_confirmation(&detail, Some(true), false).is_none());

        detail.decision.reason_codes.push("INGEST_CONFLICT".into());
        for decision in [true, false] {
            let notice = conflict_confirmation(&detail, Some(decision), false).unwrap();
            assert!(notice.contains("本次提交不会结束"));
            assert!(notice.contains("只有发布"));
            assert!(notice.contains("原战报保留"));
        }
        let notice = conflict_confirmation(&detail, Some(true), true).unwrap();
        assert!(notice.contains("自动发布后才会结束审核"));
        let automatic = conflict_confirmation(&detail, None, false).unwrap();
        assert!(automatic.contains("不会结束冲突审核，即使发布也是如此"));
        assert!(automatic.contains("原战报保留"));
    }

    #[test]
    fn pending_changes_do_not_replace_the_current_rating_status() {
        let mut detail = MatchDetailResponse::default();
        detail.decision.status = RatingStatus::Review;
        assert_eq!(current_rating_status(&detail), "当前待审（未计分）");
        detail.decision.reason_codes.push("PENDING_HISTORY".into());
        assert_eq!(current_rating_status(&detail), "当前待审（未计分）");
        detail.decision.status = RatingStatus::Rated;
        assert_eq!(current_rating_status(&detail), "当前已计分");
        detail.decision.status = RatingStatus::Archived;
        assert_eq!(current_rating_status(&detail), "当前仅复盘");
    }

    #[test]
    fn ability_events_follow_all_ten_slots_including_guests() {
        use zhenxin_core::{IngestParticipant, SkillEvent};

        let mut detail = MatchDetailResponse::default();
        detail.match_data.participants = (1..=10)
            .map(|participant_id| IngestParticipant {
                participant_id,
                ..Default::default()
            })
            .collect();
        detail.deltas = (1..=10)
            .rev()
            .map(|slot| ParticipantRatingDelta {
                participant_id: slot,
                is_roster_member: slot < 9,
                score_before: Some(1500),
                score_after: Some(1500 + slot),
                delta: Some(0), // 不从展示分反推涨跌。
                event: Some(SkillEvent {
                    mu_before: 25.0,
                    mu_after: 25.0 + f64::from(slot) / 10.0,
                    sigma_before: 8.33,
                    sigma_after: 8.20,
                    personal_delta: -1.25,
                    outcome_delta: 2.0,
                    ..Default::default()
                }),
                ..Default::default()
            })
            .collect();
        for p in &detail.match_data.participants {
            let slot = p.participant_id;
            let seat = seat_rating(&detail, slot).unwrap();
            assert_eq!(seat.is_roster_member, slot < 9);
            let [summary, split] = ability_lines(Some(seat), ContributionQuality::Full, false);
            assert!(summary.contains(&format!("1500 → {} · 涨跌 +0", 1500 + slot)));
            assert!(summary.contains("μ 25.00 →"));
            assert!(split.contains("个人 -1.25 分"));
            assert!(split.contains("胜负 +2.00 分"));
        }
        let [_, outcome_only] = ability_lines(
            seat_rating(&detail, 10),
            ContributionQuality::OutcomeOnly,
            false,
        );
        assert!(outcome_only.contains("个人 —"));
        assert!(outcome_only.contains("胜负 +2.00 分"));
        detail.deltas[0].event = None;
        let [no_event, missing_split] =
            ability_lines(seat_rating(&detail, 10), ContributionQuality::Full, false);
        assert!(no_event.contains("涨跌 +0 · 能力事件 —"));
        assert!(missing_split.contains("个人 —　胜负 —"));
        assert_eq!(
            ability_lines(seat_rating(&detail, 11), ContributionQuality::Full, false)[0],
            "展示分 — → — · 涨跌 — · 能力事件 —"
        );
        detail.deltas.push(ParticipantRatingDelta {
            participant_id: 10,
            ..Default::default()
        });
        assert!(seat_rating(&detail, 10).is_none());
    }

    #[test]
    fn v3_preview_shows_supplied_coverage_and_rule_text_has_no_weights() {
        use zhenxin_core::V3Coverage;

        let mut diff = RunDiff::default();
        assert!(v3_coverage_text(&diff).is_none());
        diff.v3 = Some(V3Coverage {
            rated: 12,
            timeline: 9,
            control: 7,
            outcome_only: 2,
            late_penalties: 1,
        });
        assert_eq!(
            v3_coverage_text(&diff).unwrap(),
            "V3 候选覆盖：计分 12 场 · 时间线 9 场 · 控制 7 场 · 仅胜负 2 场 · 末段扣分 1 次"
        );
        assert_eq!(
            rule_text(&ScoringConfig::v3()),
            "V3 第五版 · 最短时长 420 秒"
        );
        assert!(rule_text(&ScoringConfig::default()).contains("胜负下限"));
        assert_eq!(
            ability_lines(None, ContributionQuality::OutcomeOnly, true)[1],
            "服务端未提供 V3 结算明细"
        );
    }
}
