use super::{logic::position, OfferBoard, Palette, TeamBoard};
use crate::state::RatingWork;
use crate::views::{asset_icon_slot, honors, match_detail, roster::delta_display};
use gpui::{
    div, px, Context, Div, FontWeight, Hsla, InteractiveElement, IntoElement, ParentElement,
    Render, RenderImage, StatefulInteractiveElement, Styled, Window,
};
use std::{cell::RefCell, collections::HashMap, rc::Rc, sync::Arc};
use winapi::shared::windef::HWND;
use zhenxin_core::{is_v3, match_honors, MatchDetailResponse, RatingStatus};

type Game = (String, i64);

#[derive(Clone)]
pub(super) enum Command {
    Fold(String, bool),
    Dismiss(String),
    Finish(Game, bool),
    Reply(String, String, bool),
}

pub(super) type Queue = Rc<RefCell<Vec<Command>>>;

#[derive(PartialEq)]
pub(super) enum Content {
    Team(Box<TeamBoard>, bool),
    Stack(Option<OfferBoard>, Option<Box<Report>>),
}

#[derive(PartialEq)]
pub(super) struct Report {
    pub detail: MatchDetailResponse,
    pub rating_work: Option<RatingWork>,
    pub seconds: u64,
    pub paused: bool,
    pub me: String,
    pub admin: bool,
    pub icons: HashMap<String, Arc<RenderImage>>,
    pub champion_names: Rc<HashMap<i32, String>>,
}

pub(super) struct Panel {
    pub hwnd: Option<HWND>,
    pub palette: Palette,
    pub content: Option<Content>,
    pub queue: Queue,
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let root = div()
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(p.bg_canvas)
            .font_family("Microsoft YaHei UI")
            .text_color(p.text_primary)
            .text_size(px(12.))
            .line_height(px(17.));
        match &self.content {
            Some(Content::Team(team, folded)) => root.child(self.team(team.as_ref(), *folded)),
            Some(Content::Stack(offer, report)) => root
                .children(offer.iter().map(|o| self.offer(o)))
                .children(report.iter().map(|r| self.report(r))),
            None => root,
        }
    }
}

fn row() -> Div {
    div().flex().items_center().flex_shrink_0()
}
fn title(text: impl Into<String>) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(text.into())
}
fn fill(text: impl Into<String>) -> Div {
    div().flex_1().min_w_0().truncate().child(text.into())
}
fn cell(text: impl Into<String>, width: f32, color: Hsla) -> Div {
    div()
        .w(px(width))
        .flex_shrink_0()
        .text_center()
        .text_color(color)
        .truncate()
        .child(text.into())
}
fn card(p: Palette) -> Div {
    div()
        .w_full()
        .min_h_0()
        .flex()
        .flex_col()
        .overflow_hidden()
        .bg(p.bg_card)
        .border_1()
        .border_color(p.border_strong)
        .rounded(px(8.))
}

impl Panel {
    fn button(
        &self,
        id: &'static str,
        label: &'static str,
        action: Command,
        primary: bool,
    ) -> impl IntoElement {
        let p = self.palette;
        let queue = self.queue.clone();
        row()
            .id(id)
            .justify_center()
            .cursor_pointer()
            .rounded(px(5.))
            .h(px(24.))
            .px(px(8.))
            .bg(if primary { p.accent } else { p.bg_elevated })
            .text_color(if primary {
                p.accent_fg
            } else {
                p.text_secondary
            })
            .hover(move |s| s.bg(if primary { p.accent_hover } else { p.bg_hover }))
            .on_click(move |_, _, _| queue.borrow_mut().push(action.clone()))
            .child(label)
    }

    fn team(&self, board: &TeamBoard, folded: bool) -> Div {
        let p = self.palette;
        let close = Command::Dismiss(board.key.clone());
        let fold = Command::Fold(board.key.clone(), !folded);
        let (heading, color, tint) = assignment(board, p);
        let ready = readiness(board);
        let total = board.plan.blue.members.len() + board.plan.red.members.len();
        let title_text = if total == 10 {
            format!("分队  ·  第 {} 轮", board.round)
        } else {
            format!("预分队  ·  {total} 人")
        };
        if folded {
            return card(p)
                .h_full()
                .items_center()
                .justify_between()
                .py(px(5.))
                .bg(tint)
                .child(self.button("expand", "展开", fold, false))
                .child(title(heading).text_color(color))
                .child(div().text_size(px(11.)).child(format!("{ready}/{total}")))
                .child(self.button("close", "×", close, false));
        }
        let mut list = div().id("lineup").flex_1().min_h_0().overflow_y_scroll();
        for (side, name, team, fg, bg, prob) in [
            (
                "blue",
                "蓝方",
                &board.plan.blue,
                p.blue,
                p.blue_team_bg,
                board.plan.blue_win_prob,
            ),
            (
                "red",
                "红方",
                &board.plan.red,
                p.red,
                p.red_team_bg,
                1. - board.plan.blue_win_prob,
            ),
        ] {
            list = list.child(
                row()
                    .h(px(30.))
                    .px(px(9.))
                    .bg(bg)
                    .text_color(fg)
                    .justify_between()
                    .child(title(name))
                    .child(format!("胜率 {:.1}%", prob.clamp(0., 1.) * 100.))
                    .child(format!("均分 {:.0}", team.mean_score)),
            );
            for i in 0..team.members.len().min(5) {
                let member = team.members.get(i);
                let mine = member.is_some_and(|m| !board.my_key.is_empty() && m.id == board.my_key);
                let status = member.map_or("—", |m| {
                    position(board.positions.get(&m.id).map(String::as_str), side)
                });
                let status_color = match status {
                    "就绪" => p.green,
                    "换边" | "观战中" => p.amber,
                    _ => p.text_muted,
                };
                list =
                    list.child(
                        row()
                            .h(px(29.))
                            .gap(px(5.))
                            .px(px(9.))
                            .bg(if mine { bg } else { p.bg_card })
                            .child(cell(
                                if mine {
                                    "我".to_string()
                                } else {
                                    (i + 1).to_string()
                                },
                                16.,
                                if mine { fg } else { p.text_muted },
                            ))
                            .child(
                                fill(member.map_or("—", |m| nonempty(&m.name)))
                                    .text_color(if mine { fg } else { p.text_primary }),
                            )
                            .child(cell(
                                member.map_or_else(|| "—".into(), |m| m.score.to_string()),
                                42.,
                                p.text_secondary,
                            ))
                            .child(cell(status, 44., status_color)),
                    );
            }
        }
        let mut body = card(p)
            .h_full()
            .child(
                row()
                    .px(px(8.))
                    .h(px(38.))
                    .gap(px(4.))
                    .child(fill(title_text).font_weight(FontWeight::SEMIBOLD))
                    .child(self.button("fold", "收起", fold, false))
                    .child(self.button("close", "×", close, false)),
            )
            .child(
                row()
                    .px(px(10.))
                    .h(px(32.))
                    .justify_between()
                    .bg(tint)
                    .text_color(color)
                    .child(title(format!("我的去向  ·  {heading}")))
                    .child(format!("已就绪 {ready}/{total}")),
            );
        if board.waiting {
            body = body.child(
                row()
                    .h(px(26.))
                    .px(px(9.))
                    .text_size(px(11.))
                    .text_color(p.amber)
                    .child("上局未结算，沿用之前评分，可手动重算"),
            );
        }
        body.child(list)
    }

    fn offer(&self, offer: &OfferBoard) -> Div {
        let p = self.palette;
        let reply = |accept| Command::Reply(offer.room_id.clone(), offer.offer_id.clone(), accept);
        card(p)
            .h(px(108.))
            .flex_shrink_0()
            .px(px(12.))
            .justify_center()
            .gap(px(6.))
            .child(
                row()
                    .justify_between()
                    .text_color(p.amber)
                    .child(title("候补叫号"))
                    .child(format!("还剩 {} 秒", offer.seconds_left)),
            )
            .child(fill(nonempty(&offer.room_name)).flex_none().w_full())
            .child(
                row()
                    .justify_end()
                    .gap(px(8.))
                    .child(self.button("pass", "拒绝", reply(false), false))
                    .child(self.button("join", "确认加入", reply(true), true)),
            )
    }

    fn report(&self, r: &Report) -> Div {
        let p = self.palette;
        let detail = &r.detail;
        let game = &detail.match_data;
        let decision = &detail.decision;
        let preseason = detail.season_id == Some(crate::seasons::PRESEASON);
        let rating_status = if preseason {
            RatingStatus::Archived
        } else {
            decision.status
        };
        let v3 = is_v3(&detail.rule_version);
        let key = (game.platform_id.clone(), game.game_id);
        let match_key = format!("{}:{}", game.platform_id, game.game_id);
        let slots = match_detail::slot_ratings(detail);
        let honors_by_slot = match_honors(&game.participants);
        let mine = game
            .participants
            .iter()
            .find(|m| !r.me.is_empty() && m.puuid == r.me);
        let (heading, color) = match mine.map(|m| m.win) {
            Some(true) => ("胜利", p.green),
            Some(false) => ("战败", p.red),
            None => ("赛后战报", p.text_primary),
        };
        let status = match rating_status {
            _ if preseason => "预赛季 · 仅供复盘",
            RatingStatus::Rated if v3 => "V3 · 已计分",
            RatingStatus::Rated => "已计分",
            RatingStatus::Review => "待审核",
            RatingStatus::Archived => "未计分",
        };
        let status = match r.rating_work {
            Some(work) if rating_status != RatingStatus::Rated => work.label().into(),
            Some(work) => format!("{status} · {}", work.label()),
            None => status.into(),
        };
        let season = detail
            .season_id
            .filter(|id| *id > 0)
            .map(|id| format!("{} · ", crate::seasons::season_label(id)))
            .unwrap_or_default();
        let clock = if r.paused {
            "已暂停".into()
        } else {
            format!("{} 秒", r.seconds)
        };
        let mut body = card(p).flex_1().child(
            row()
                .h(px(40.))
                .px(px(10.))
                .gap(px(7.))
                .child(title(heading).text_size(px(15.)).text_color(color))
                .child(fill(format!("{season}{status}  ·  {clock}")).text_color(p.text_secondary))
                .child(self.button(
                    "detail",
                    "详情  →",
                    Command::Finish(key.clone(), true),
                    true,
                ))
                .child(self.button("close-report", "×", Command::Finish(key, false), false)),
        );
        let mut list = div().id("results").min_h_0().flex_1().overflow_y_scroll();
        if rating_status != RatingStatus::Rated {
            let reason = match r.rating_work {
                Some(RatingWork::Recalculating) => "服务端正在处理本局，发布后更新评分。".into(),
                Some(RatingWork::Failed) => "本局自动重算失败，管理员可在评分管理中重试。".into(),
                _ => decision.explanation(),
            };
            list = list.child(
                div()
                    .px(px(10.))
                    .py(px(4.))
                    .text_color(p.amber)
                    .bg(p.amber_soft)
                    .child(if reason.is_empty() {
                        "本局未计分，暂无说明".to_owned()
                    } else {
                        reason
                    }),
            );
        }
        let mut members: Vec<_> = game.participants.iter().collect();
        members.sort_by_key(|m| (m.team_id, m.participant_id));
        let mut side = None;
        for m in members {
            if side != Some(m.team_id) {
                side = Some(m.team_id);
                let (name, tone, bg) = match m.team_id {
                    100 => ("蓝方", p.blue, p.blue_team_bg),
                    200 => ("红方", p.red, p.red_team_bg),
                    _ => ("其他", p.text_secondary, p.bg_elevated),
                };
                list = list.child(
                    row()
                        .h(px(24.))
                        .px(px(8.))
                        .bg(bg)
                        .text_size(px(11.))
                        .child(
                            fill(format!("{name}  ·  {}", if m.win { "胜" } else { "负" }))
                                .text_color(tone),
                        )
                        .child(cell("K / D / A", 68., p.text_secondary))
                        .child(cell("贡献", 46., p.text_secondary))
                        .child(cell("涨跌", 46., p.text_secondary)),
                );
            }
            let seat = slots.get(&m.participant_id).copied();
            let ability = match_detail::visible_ability(seat, rating_status, r.admin);
            let (delta, ink) = delta_display(ability.delta, p);
            let contribution = match_detail::visible_contribution(
                seat,
                rating_status,
                decision.contribution_quality,
                preseason,
            );
            let score = match_detail::contribution_text(
                contribution.map(|c| c.score),
                v3 || contribution.is_some_and(|c| c.v3.is_some()),
            );
            let medal = match_detail::medal(contribution).unwrap_or("");
            let me = !r.me.is_empty() && m.puuid == r.me;
            let icon = r.icons.get(&format!("champ:{}", m.champion_id));
            let champion = r
                .champion_names
                .get(&m.champion_id)
                .map_or("—", String::as_str);
            let name = if m.game_name.trim().is_empty() {
                seat.and_then(|s| s.display_name.as_deref()).unwrap_or("—")
            } else {
                &m.game_name
            };
            list = list.child(
                row()
                    .h(px(30.))
                    .px(px(8.))
                    .bg(if me { p.accent_soft } else { p.bg_card })
                    .child(asset_icon_slot(icon, 23., 5., "—", p))
                    .child(
                        div()
                            .ml(px(5.))
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(div().truncate().line_height(px(14.)).child(format!(
                                "{}{}",
                                if me { "我 · " } else { "" },
                                nonempty(name)
                            )))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(3.))
                                    .line_height(px(12.))
                                    .child(
                                        div()
                                            .min_w(px(26.))
                                            .truncate()
                                            .text_size(px(10.))
                                            .text_color(p.text_secondary)
                                            .child(champion.to_owned()),
                                    )
                                    .children(honors::strip(
                                        "postgame",
                                        &match_key,
                                        m.participant_id,
                                        honors_by_slot
                                            .get(&m.participant_id)
                                            .map_or(&[], Vec::as_slice),
                                        p,
                                    )),
                            ),
                    )
                    .child(
                        cell(medal, 32., p.amber)
                            .font_weight(FontWeight::BOLD)
                            .text_size(px(10.)),
                    )
                    .child(cell(match_detail::kda_text(m).0, 68., p.text_secondary))
                    .child(cell(score, 46., p.text_primary))
                    .child(cell(delta, 46., ink)),
            );
        }
        if game.participants.is_empty() {
            list = list.child(div().p(px(12.)).child("暂无参赛数据"));
        }
        body = body.child(list);
        let countdown_hint = if r.paused {
            "移开鼠标继续倒计时"
        } else {
            "悬停暂停自动关闭"
        };
        body.child(
            row()
                .h(px(23.))
                .justify_center()
                .text_size(px(11.))
                .text_color(p.text_muted)
                .child(if v3 && decision.status == RatingStatus::Rated {
                    format!("{} {countdown_hint}", match_detail::V3_MEDAL_NOTE)
                } else {
                    countdown_hint.into()
                }),
        )
    }
}

fn nonempty(name: &str) -> &str {
    if name.trim().is_empty() {
        "—"
    } else {
        name
    }
}

fn readiness(board: &TeamBoard) -> usize {
    [(&board.plan.blue, "blue"), (&board.plan.red, "red")]
        .into_iter()
        .map(|(team, side)| {
            team.members
                .iter()
                .take(5)
                .filter(|m| board.positions.get(&m.id).map(String::as_str) == Some(side))
                .count()
        })
        .sum()
}

fn assignment(board: &TeamBoard, p: Palette) -> (&'static str, Hsla, Hsla) {
    let mine = |m: &zhenxin_core::BalanceMember| !board.my_key.is_empty() && m.id == board.my_key;
    if board.plan.blue.members.iter().any(mine) {
        ("蓝方", p.blue, p.blue_team_bg)
    } else if board.plan.red.members.iter().any(mine) {
        ("红方", p.red, p.red_team_bg)
    } else if board
        .positions
        .get(&board.my_key)
        .is_some_and(|s| s == "spectator")
    {
        ("观战", p.amber, p.amber_soft)
    } else {
        ("待定", p.text_secondary, p.bg_elevated)
    }
}
