use super::Workbench;
use crate::admin_v2::seasons::{beijing_time, SeasonChange, SeasonData, TIME_FORMAT};
use crate::admin_v2::{Action, Tab};
use gpui::component::input::{Input, InputState};
use gpui::prelude::FluentBuilder as _;
use gpui::{div, px, Div, Entity, FontWeight, ParentElement as _, Styled as _};
use zhenxin_core::{RunDiff, SeasonSummary};

const RULES: &str = "按创建时间加对局时长推算结束时间，恰好到截止时刻算下一季。预赛季只供复盘。上季满 10 场计分局，下季继承最终分与 1500 分差值的 50%；不足 10 场从 1500 分开始。全员重新定级。启用后，首次收到的合格往季战报将自动修订历史榜和后续赛季成绩。";

fn season_name(id: i64) -> String {
    if id == 0 {
        "预赛季".into()
    } else {
        format!("S{id}")
    }
}

fn summary_times(summary: &SeasonSummary, current: bool) -> String {
    let s = &summary.season;
    if s.id == 0 {
        let start = s.end_ms.map_or_else(|| "未安排".into(), beijing_time);
        let mut text = format!("S1 开始：{start}");
        if current {
            let end = s
                .scheduled_end_ms
                .map_or_else(|| "未安排".into(), beijing_time);
            text.push_str(&format!(" · S1 计划结束：{end}"));
        }
        text
    } else {
        let label = if current { "计划结束" } else { "结束" };
        let end = s.end_ms.map_or_else(|| "未安排".into(), beijing_time);
        format!("开始：{} · {label}：{end}", beijing_time(s.start_ms))
    }
}

impl Workbench<'_> {
    pub(super) fn seasons(&self) -> Div {
        let state = &self.app.admin_v2;
        let panel = self.panel("赛季管理").child(self.muted(RULES));
        let (target, seasons) = match &state.seasons {
            SeasonData::Unknown => return panel.child(self.warn("未取得赛季数据，请刷新重试。")),
            SeasonData::Unsupported => return panel.child(self.muted(
                "当前服务端未提供赛季接口。升级服务端后可使用赛季管理；其他评分管理操作不受影响。",
            )),
            SeasonData::Available {
                target, seasons, ..
            } => (target, seasons),
        };
        let now = chrono::Utc::now().timestamp_millis();
        let mut panel = panel.child(self.muted(format!(
            "正式批次 {} · 以下时间均为北京时间（UTC+8）",
            target.run_id
        )));
        if let Some((current, history)) = seasons.split_last() {
            let status = if current.season.id == 0 {
                "等待 S1 开始"
            } else {
                "当前正式赛季"
            };
            panel = panel.child(self.season_summary(current, Some(status), true));

            if !history.is_empty() {
                panel = panel.child(
                    self.line()
                        .child(self.muted("历史赛季"))
                        .child(self.pager(history.len()))
                        .children(
                            history
                                .iter()
                                .rev()
                                .skip(self.page(history.len()) * super::PAGE_SIZE)
                                .take(super::PAGE_SIZE)
                                .map(|item| self.season_summary(item, None, false)),
                        ),
                );
            }
        } else {
            panel = panel.child(self.badge("赛季未启用"));
        }
        if !state.seasons.uses_v3() {
            return panel.child(
                self.line()
                    .child(self.warn("请先试算并发布 V3 第五版，再管理赛季。"))
                    .child(self.row().child(self.btn(
                        "adm-seasons-runs",
                        "前往历史试算",
                        Action::Go(Tab::Runs),
                    ))),
            );
        }
        if state.seasons.setup_allowed(now) {
            let title = if seasons.is_empty() {
                "启用赛季"
            } else {
                "修改 S1 计划"
            };
            return panel.child(
                self.line()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(self.muted(format!(
                        "北京时间（UTC+8）：{TIME_FORMAT}。计划结束时间可留空。"
                    )))
                    .child(
                        self.row()
                            .child(self.season_input("S1 开始时间", &state.season_start))
                            .child(self.season_input("S1 计划结束时间（可选）", &state.season_end)),
                    )
                    .child(self.row().child(self.primary(
                        "adm-season-preview",
                        "核对并创建赛季试算",
                        Action::PreviewSeason,
                    ))),
            );
        }
        if let Some(season) = state.seasons.running(now) {
            let schedule = self
                .line()
                .child(div().font_weight(FontWeight::SEMIBOLD).child("计划结束"))
                .child(self.muted(format!(
                    "北京时间（UTC+8）：{TIME_FORMAT}。到达设定时间时，服务端自动开启下一赛季。"
                )))
                .child(
                    self.row()
                        .child(self.season_input("计划结束时间", &state.season_end)),
                )
                .child(
                    self.row()
                        .child(self.btn(
                            "adm-season-schedule",
                            "核对计划结束时间",
                            Action::ScheduleSeason,
                        ))
                        .when(season.end_ms.is_some(), |r| {
                            r.child(self.btn(
                                "adm-season-unschedule",
                                "取消计划结束",
                                Action::CancelSeasonSchedule,
                            ))
                        }),
                );
            return panel.child(schedule).child(
                self.line()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("手动结束"))
                    .child(
                        self.muted(
                            "先查看服务端给出的本季最终分与下季开季分，再决定是否立即换季。",
                        ),
                    )
                    .child(self.row().child(self.btn(
                        "adm-season-project",
                        "查看结算预览",
                        Action::ProjectSeason,
                    ))),
            );
        }
        panel.child(self.warn("当前赛季分界已到，请刷新后核对服务端的换季结果。"))
    }

    fn season_input(&self, label: &'static str, input: &Entity<InputState>) -> Div {
        div()
            .w(px(210.))
            .flex()
            .flex_col()
            .gap_1()
            .child(self.muted(label))
            .child(Input::new(input).h(px(self.d.input_h)))
    }

    fn season_summary(&self, summary: &SeasonSummary, status: Option<&str>, current: bool) -> Div {
        self.line()
            .child(
                self.row()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(season_name(summary.season.id)),
                    )
                    .when_some(status, |row, status| row.child(self.badge(status)))
                    .child(self.muted(format!(
                        "计分 {}/{} 场 · 参赛 {} 人 · 上榜 {} 人",
                        summary.rated_matches,
                        summary.total_matches,
                        summary.players,
                        summary.ranked
                    ))),
            )
            .child(self.muted(summary_times(summary, current)))
            .when(summary.season.id > 0, |row| {
                row.child(self.muted(format!(
                    "计分最短时长：{} 秒",
                    summary.season.min_duration_secs
                )))
            })
            .when(!summary.reason.is_empty(), |row| {
                row.child(self.muted(format!(
                    "更新：{} · {}",
                    beijing_time(summary.updated_at),
                    summary.reason
                )))
            })
    }

    pub(super) fn season_diff(&self, diff: &RunDiff) -> Div {
        let last = diff.seasons.last().map(|s| s.season.id);
        // 候选核对优先显示变更可能涉及的最新分界，不掩盖赛季 0 的归档结果。
        let shown = |item: &&SeasonSummary| item.season.id == 0 || Some(item.season.id) == last;
        self.line()
            .child(
                self.row()
                    .child(self.badge(format!(
                        "目标批次：{} 个正式赛季",
                        diff.seasons.iter().filter(|s| s.season.id > 0).count()
                    )))
                    .child(self.muted("以下时间均为北京时间（UTC+8）")),
            )
            .children(diff.seasons.iter().filter(shown).map(|item| {
                let current = Some(item.season.id) == last;
                self.season_summary(item, current.then_some("目标批次当前赛季"), current)
            }))
    }

    pub(super) fn season_confirmation(&self, panel: Div, change: &SeasonChange) -> Div {
        let panel = panel.child(self.muted(format!("基于正式批次 {}", change.target().run_id)));
        match change {
            SeasonChange::Preview { .. } => {
                panel.child(self.muted(
                    "此操作只生成试算候选。核对历史试算差异并单独发布后，赛季计划才会生效。",
                ))
            }
            SeasonChange::Schedule { .. } => {
                panel.child(self.warn("确认后服务端立即发布新日程，不会生成待发布候选。"))
            }
            SeasonChange::End(target) => {
                let mut panel = panel
                    .child(self.warn("确认后服务端立即结算本季并开启下一赛季。此操作不能撤销。"));
                if let Some(p) = self
                    .app
                    .admin_v2
                    .projection
                    .as_ref()
                    .filter(|p| &p.target == target)
                {
                    panel = panel
                        .child(
                            self.muted("服务端结算预览：本季排名、计分场次、最终分 → 下季开季分"),
                        )
                        .child(self.muted(format!(
                                "名单 {} 人，其中 {} 人未完成定级。",
                                p.players.len(),
                                p.players
                                    .iter()
                                    .filter(|player| player.rank.is_none())
                                    .count()
                            )))
                        .child(self.pager(p.players.len()))
                        .children(self.items(&p.players).map(|(_, player)| {
                            let rank = player
                                .rank
                                .map_or_else(|| "未上榜".into(), |rank| format!("第 {rank} 名"));
                            self.line()
                                .child(self.row().child(player.display_name.clone()).child(
                                    self.muted(format!(
                                        "{rank} · {} 场 · {} 分 → {} 分",
                                        player.games, player.final_score, player.opening_score
                                    )),
                                ))
                        }));
                    if p.players.is_empty() {
                        panel = panel.child(self.muted("服务端未返回需要展示的玩家。"));
                    }
                }
                panel
            }
        }
    }

    pub(super) fn season_confirmation_label(change: &SeasonChange) -> &'static str {
        match change {
            SeasonChange::Preview { .. } => "确认创建赛季试算",
            SeasonChange::Schedule { end: Some(_), .. } => "确认发布日程",
            SeasonChange::Schedule { end: None, .. } => "确认取消计划结束",
            SeasonChange::End(_) => "确认立即换季",
        }
    }
}
