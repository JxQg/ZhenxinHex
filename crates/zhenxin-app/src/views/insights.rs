//! 两个列表共用主舞台滚动、分页和详情。所有比例均为服务端给出的登录账号胜率。
use super::{action_btn, card, match_detail::status_badge, percent_text, section_title};
use crate::state::RatingWork;
use crate::theme::{DensityMetrics, Palette};
use crate::ui::{badge_pill_sized, format_duration, format_timestamp, rating_work_badge};
use crate::{NavTab, ZhenxinApp};
use gpui::component::input::Input;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, px, Context, Div, FontWeight, InteractiveElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _,
};
use zhenxin_core::{
    AutoRecalculation, CustomMatchQuery, CustomMatchSummary, MatchupStats, PlayerMatchup,
    RatingStatus,
};

const PEER_PAGE_SIZE: usize = 20;

fn custom_match_work(
    m: &CustomMatchSummary,
    task: Option<&AutoRecalculation>,
) -> Option<RatingWork> {
    RatingWork::for_summary(m.recalculating, task)
}

fn stats_text(stats: &MatchupStats) -> String {
    format!(
        "{} 场 · {} 胜 · {}",
        stats.games,
        stats.wins,
        percent_text(stats.win_rate, 1)
    )
}

pub(super) fn matchup_line(peer: &PlayerMatchup, p: Palette, d: DensityMetrics) -> Div {
    div()
        .flex()
        .flex_wrap()
        .gap_2()
        .text_size(px(d.fs_xs))
        .child(div().text_color(p.blue).child(format!(
            "同队 {} 场 {}",
            peer.ally.games,
            percent_text(peer.ally.win_rate, 1)
        )))
        .child(div().text_color(p.red).child(format!(
            "对阵 {} 场 {}",
            peer.enemy.games,
            percent_text(peer.enemy.win_rate, 1)
        )))
}

pub(crate) fn with_matchup(
    row: Div,
    peer: Option<&PlayerMatchup>,
    p: Palette,
    d: DensityMetrics,
) -> Div {
    match peer {
        Some(peer) => div()
            .flex()
            .flex_col()
            .child(row)
            .child(div().px_2().pb_1().child(matchup_line(peer, p, d))),
        None => row,
    }
}

fn message(text: impl Into<String>, p: Palette, d: DensityMetrics) -> Div {
    card(p, d)
        .py_6()
        .text_size(px(d.fs_sm))
        .text_color(p.text_secondary)
        .child(text.into())
}

fn pager(
    page: usize,
    pages: usize,
    p: Palette,
    d: DensityMetrics,
    cx: &Context<ZhenxinApp>,
    change: fn(&mut ZhenxinApp, usize),
) -> Div {
    let mut bar = div()
        .flex()
        .items_center()
        .gap_2()
        .text_color(p.text_muted)
        .text_size(px(d.fs_sm));
    for (label, target) in [("上一页", page.saturating_sub(1)), ("下一页", page + 1)] {
        if target > page {
            bar = bar.child(format!("第 {page} / {pages} 页"));
        }
        if target == 0 || target > pages {
            continue;
        }
        let app = cx.entity();
        bar = bar.child(action_btn(
            label,
            label,
            p.bg_card,
            p.text_primary,
            p.bg_hover,
            p.border,
            d,
            move |_, cx| {
                app.update(cx, |this, cx| {
                    change(this, target);
                    cx.notify();
                });
            },
        ));
    }
    bar
}

impl ZhenxinApp {
    pub(crate) fn render_matchups(&self, p: Palette, d: DensityMetrics, cx: &Context<Self>) -> Div {
        let mut root = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(d.gap))
            .children(self.season_picker(super::seasons::SeasonPage::Matchups, p, d, cx));
        let data = self.insights.visible_matchups();
        let preseason = super::seasons::is_preseason(&self.roster, self.insights.matchup_season_id);
        let account = self.lcu.logged_in();
        let app = cx.entity();
        let header = card(p, d)
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(section_title("敌友胜率", p, d))
                    .when(!preseason, |el| {
                        el.child(action_btn(
                            "refresh-peers",
                            "刷新",
                            p.bg_elevated,
                            p.text_primary,
                            p.bg_hover,
                            p.border,
                            d,
                            move |_, cx| {
                                app.update(cx, |this, cx| {
                                    this.load_matchups();
                                    cx.notify();
                                });
                            },
                        ))
                    }),
            )
            .when_some(account.filter(|_| !preseason), |el, me| {
                el.child(
                    div()
                        .text_size(px(d.fs_sm))
                        .text_color(p.text_secondary)
                        .child(format!(
                            "{} · 仅统计当前账号的计分局，胜率均为我方视角",
                            me.full_name()
                        )),
                )
            });
        root = root.child(header);
        if preseason {
            return root.child(message("预赛季没有正式计分，不提供敌友胜率。", p, d));
        }
        if account.is_none() {
            return root.child(message(
                "请先登录 LOL 客户端，查看与其他玩家的交手记录。",
                p,
                d,
            ));
        }
        if !self.server.connected || self.roster.publication().is_none() {
            return root.child(message("请先连接服务端并刷新名单。", p, d));
        }
        if let Some(error) = &data.error {
            return root.child(message(&error.message, p, d));
        }
        let Some(response) = &data.data else {
            return root.child(message(
                if data.loading {
                    "正在加载敌友胜率…"
                } else {
                    "请刷新敌友胜率。"
                },
                p,
                d,
            ));
        };
        if response.players.is_empty() {
            return root.child(message("当前账号还没有共同参与的计分局。", p, d));
        }
        let page = self.insights.matchup_page.max(1);
        let count = response.players.len();
        let pages = count.div_ceil(PEER_PAGE_SIZE);
        let line = || {
            div()
                .flex()
                .items_center()
                .gap_2()
                .px_3()
                .py_2()
                .text_size(px(d.fs_sm))
        };
        let table = card(p, d)
            .p_0()
            .overflow_hidden()
            .child(
                line()
                    .bg(p.bg_elevated)
                    .text_color(p.text_muted)
                    .child(div().flex_1().child(format!("玩家 · {count} 人")))
                    .child(div().flex_1().text_color(p.blue).child("同队 · 我的胜率"))
                    .child(div().flex_1().text_color(p.red).child("对阵 · 我的胜率")),
            )
            .children(
                response
                    .players
                    .iter()
                    .skip((page - 1) * PEER_PAGE_SIZE)
                    .take(PEER_PAGE_SIZE)
                    .enumerate()
                    .map(|(i, peer)| {
                        let id = peer.player_id.clone();
                        line()
                            .id(("peer", i))
                            .border_t_1()
                            .border_color(p.border)
                            .text_color(p.text_primary)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(peer.display_name.clone()),
                                    )
                                    .when(id.is_none(), |el| {
                                        el.child(badge_pill_sized(
                                            "访客",
                                            p.bg_elevated,
                                            p.text_muted,
                                            d.fs_xs,
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_color(p.blue)
                                    .child(stats_text(&peer.ally)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_color(p.red)
                                    .child(stats_text(&peer.enemy)),
                            )
                            .when_some(id, |el, id| {
                                el.cursor_pointer().hover(|s| s.bg(p.bg_hover)).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.active_tab = NavTab::Record;
                                        this.user_picked_player = true;
                                        this.set_record_season(this.insights.matchup_season_id);
                                        this.request_player_record(id.clone(), None, 1, false);
                                        cx.notify();
                                    }),
                                )
                            })
                    }),
            );
        root.child(table).when(pages > 1, |el| {
            el.child(pager(page, pages, p, d, cx, |app, n| {
                app.insights.matchup_page = n
            }))
        })
    }

    pub(crate) fn search_custom_matches(&mut self, cx: &Context<Self>) {
        self.insights.query.keyword = self.custom_search.read(cx).value().trim().to_owned();
        self.refresh_custom_matches(1);
    }

    pub(crate) fn render_custom_matches(
        &self,
        p: Palette,
        d: DensityMetrics,
        cx: &Context<Self>,
    ) -> Div {
        let search = cx.entity();
        let reset = cx.entity();
        let preseason = super::seasons::is_preseason(&self.roster, self.insights.query.season_id);
        let filters = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .items_center()
            .text_size(px(d.fs_xs))
            .when(!preseason, |el| {
                el.children(
                    [
                        (None, "全部"),
                        (Some(RatingStatus::Rated), "已计分"),
                        (Some(RatingStatus::Review), "待审核"),
                        (Some(RatingStatus::Archived), "未计分"),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(i, (status, label))| {
                        let selected = self.insights.query.status == status;
                        let app = cx.entity();
                        action_btn(
                            ("filter-status", i),
                            label,
                            if selected { p.accent } else { p.bg_card },
                            if selected {
                                p.accent_fg
                            } else {
                                p.text_secondary
                            },
                            if selected { p.accent_hover } else { p.bg_hover },
                            p.border,
                            d,
                            move |_, cx| {
                                app.update(cx, |this, cx| {
                                    this.insights.query.status = status;
                                    this.search_custom_matches(cx);
                                    cx.notify();
                                });
                            },
                        )
                    }),
                )
                .child(div().w(px(1.)).h(px(16.)).bg(p.border))
            })
            .children(
                [
                    (None, "不限时间"),
                    (Some(7), "近 7 天"),
                    (Some(30), "近 30 天"),
                ]
                .into_iter()
                .enumerate()
                .map(|(i, (days, label))| {
                    let selected = self.insights.days == days;
                    let app = cx.entity();
                    action_btn(
                        ("filter-days", i),
                        label,
                        if selected { p.accent_soft } else { p.bg_card },
                        if selected { p.accent } else { p.text_secondary },
                        p.bg_hover,
                        if selected { p.accent } else { p.border },
                        d,
                        move |_, cx| {
                            app.update(cx, |this, cx| {
                                this.insights.days = days;
                                this.search_custom_matches(cx);
                                cx.notify();
                            });
                        },
                    )
                }),
            );
        let data = &self.insights.history;
        let header = card(p, d)
            .flex()
            .flex_col()
            .gap(px(d.gap))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(section_title("总战绩", p, d))
                    .when_some(data.data.as_ref(), |el, r| {
                        el.child(
                            div()
                                .text_color(p.text_muted)
                                .text_size(px(d.fs_sm))
                                .child(format!("全服自定义 · {} 场", r.total_matches)),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.custom_search).h(px(d.input_h))),
                    )
                    .child(action_btn(
                        "custom-search",
                        "查询",
                        p.accent,
                        p.accent_fg,
                        p.accent_hover,
                        p.accent,
                        d,
                        move |_, cx| {
                            search.update(cx, |this, cx| {
                                this.search_custom_matches(cx);
                                cx.notify();
                            });
                        },
                    ))
                    .child(action_btn(
                        "custom-reset",
                        "重置",
                        p.bg_card,
                        p.text_secondary,
                        p.bg_hover,
                        p.border,
                        d,
                        move |w, cx| {
                            reset.update(cx, |this, cx| {
                                this.custom_search
                                    .update(cx, |input, cx| input.set_value("", w, cx));
                                this.insights.days = None;
                                this.insights.query = CustomMatchQuery {
                                    season_id: this.insights.query.season_id,
                                    ..Default::default()
                                };
                                this.refresh_custom_matches(1);
                                cx.notify();
                            });
                        },
                    )),
            )
            .child(filters);
        let root = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(d.gap))
            .children(self.season_picker(super::seasons::SeasonPage::CustomMatches, p, d, cx))
            .child(header);
        if !self.server.connected || self.roster.publication().is_none() {
            return root.child(message("请先连接服务端并刷新名单。", p, d));
        }
        if let Some(error) = &data.error {
            return root.child(message(&error.message, p, d));
        }
        let Some(response) = &data.data else {
            return root.child(message("正在查询自定义战绩…", p, d));
        };
        if response.matches.is_empty() {
            return root.child(message("没有符合条件的自定义对局，请调整筛选条件。", p, d));
        }
        let table =
            card(p, d)
                .p_0()
                .overflow_hidden()
                .children(response.matches.iter().enumerate().map(|(i, m)| {
                    let platform = m.platform_id.clone();
                    let id = m.game_id;
                    let team = |label: &str, names: &[String], color, won: bool| {
                        div()
                            .flex()
                            .gap_2()
                            .min_w_0()
                            .items_center()
                            .child(
                                div()
                                    .w(px(46.))
                                    .text_color(color)
                                    .child(format!("{label}{}", if won { "胜" } else { "" })),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(p.text_primary)
                                    .child(names.join("  ·  ")),
                            )
                    };
                    div()
                        .id(("custom-game", i))
                        .px_3()
                        .py_2()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .text_size(px(d.fs_sm))
                        .when(i > 0, |el| el.border_t_1().border_color(p.border))
                        .cursor_pointer()
                        .hover(|s| s.bg(p.bg_hover))
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap_2()
                                .items_center()
                                .text_size(px(d.fs_xs))
                                .text_color(p.text_muted)
                                .when_some(m.season_id, |el, id| {
                                    el.child(badge_pill_sized(
                                        crate::seasons::season_label(id),
                                        p.bg_elevated,
                                        p.text_secondary,
                                        d.fs_xs,
                                    ))
                                })
                                .when(
                                    !preseason
                                        && m.season_id != Some(crate::seasons::PRESEASON)
                                        && (!m.recalculating || m.status != RatingStatus::Review),
                                    |el| el.child(status_badge(m.status, p, d.fs_xs)),
                                )
                                .when_some(
                                    custom_match_work(m, self.roster.rating_task()),
                                    |el, work| el.child(rating_work_badge(work, p, d.fs_xs)),
                                )
                                .child(format!(
                                    "{} · {} · {}",
                                    format_timestamp(m.game_creation_ms),
                                    m.game_mode,
                                    format_duration(m.game_duration)
                                ))
                                .child(div().flex_1())
                                .child(format!("{} #{}  ›", platform, id)),
                        )
                        .when(!m.blue.is_empty(), |el| {
                            el.child(team("蓝方", &m.blue, p.blue, m.winning_team == Some(100)))
                        })
                        .when(!m.red.is_empty(), |el| {
                            el.child(team("红方", &m.red, p.red, m.winning_team == Some(200)))
                        })
                        .when(!m.other.is_empty(), |el| {
                            el.child(team("其他", &m.other, p.text_secondary, false))
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_match(
                                crate::state::DetailSource::CustomMatches,
                                platform.clone(),
                                id,
                            );
                            cx.notify();
                        }))
                }));
        let pages = response.total_matches.div_ceil(response.page_size.max(1));
        root.child(table).when(pages > 1, |el| {
            el.child(pager(
                response.page,
                pages,
                p,
                d,
                cx,
                Self::load_custom_matches,
            ))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_queued_custom_matches_show_the_global_failure() {
        let mut old: CustomMatchSummary = serde_json::from_value(serde_json::json!({
            "platformId":"CN", "gameId":42, "gameCreationMs":0, "gameDuration":1000,
            "gameMode":"ARAM", "status":"review", "blue":[], "red":[]
        }))
        .unwrap();
        let failed = AutoRecalculation {
            status: "failed".into(),
            ..Default::default()
        };
        assert!(!old.recalculating);
        assert_eq!(custom_match_work(&old, Some(&failed)), None);
        old.recalculating = true;
        assert_eq!(
            custom_match_work(&old, None),
            Some(RatingWork::Recalculating)
        );
        assert_eq!(
            custom_match_work(&old, Some(&failed)),
            Some(RatingWork::Failed)
        );
        assert_eq!(old.status, RatingStatus::Review);
    }
}
