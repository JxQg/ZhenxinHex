//! 排行榜视图：按服务端发布的名次拆分正式榜与未入榜区域，内置实时搜索框，
//! 支持快捷添加抽屉、一键同步全名单、展开绑定账号明细与联动右侧好友栏。

use crate::state::{LookupState, RatingWork, RosterState, SummonerSnapshot};
use crate::theme::{DensityMetrics, Palette};
use crate::ui::{badge_pill_sized, confidence_badge, rating_work_badge};
use crate::views::match_detail::contribution_text;
use crate::views::{action_btn, card, kda_average_text, section_title, ActionCb, StrCb};
use gpui::component::input::{Input, InputState};
use gpui::component::scroll::ScrollableElement as _;
use gpui::component::tooltip::Tooltip;
use gpui::component::{Icon, IconName};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, px, Div, Entity, FontWeight, Hsla, InteractiveElement as _, IntoElement as _,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _,
};
use std::collections::HashSet;
use zhenxin_core::{is_v3, PlayerProfile, PlayerRating, PlayerStats};

pub(crate) fn visible_standings<'a>(
    players: &'a [PlayerProfile],
    keyword: &str,
) -> (Vec<&'a PlayerProfile>, Vec<&'a PlayerProfile>) {
    let kw = keyword.trim().to_lowercase();
    let (mut formal, placing): (Vec<_>, Vec<_>) = players
        .iter()
        .filter(|p| {
            kw.is_empty()
                || p.display_name.to_lowercase().contains(&kw)
                || p.note.to_lowercase().contains(&kw)
                || p.accounts.iter().any(|a| {
                    format!("{}#{}", a.game_name, a.tag_line)
                        .to_lowercase()
                        .contains(&kw)
                })
        })
        .partition(|p| p.rating.rank.is_some());
    // 搜索只隐藏非匹配项，不重排名次；并列时保留服务端顺序。
    formal.sort_by_key(|p| p.rating.rank);
    (formal, placing)
}

pub(crate) fn last_rated_delta(rating: &PlayerRating) -> Option<i32> {
    (rating.games_count > 0).then_some(rating.last_delta)
}

pub(crate) fn streak_text(rating: &PlayerRating) -> String {
    format!(
        "当前连胜 {} 场 · 最高 {} 场 · 累计连胜奖励 {} 分",
        rating.current_streak, rating.best_streak, rating.streak_points,
    )
}

pub(crate) fn delta_display(delta: Option<i32>, palette: Palette) -> (String, Hsla) {
    match delta {
        Some(d) if d > 0 => (format!("+{d}"), palette.green),
        Some(d) if d < 0 => (d.to_string(), palette.red),
        Some(_) => ("0".into(), palette.text_muted),
        None => ("—".into(), palette.text_muted),
    }
}

pub(crate) fn win_rate_text(stats: &PlayerStats, decimals: usize) -> String {
    if stats.games_count == 0 {
        "—".into()
    } else {
        format!("{:.decimals$}%", stats.win_rate * 100.0)
    }
}

pub(crate) fn placement_text(games_count: usize) -> String {
    if games_count < 10 {
        format!("{games_count}/10")
    } else {
        "未入榜".into()
    }
}

/// 排行榜视图所需的输入控件实体。
pub struct RosterInputs<'a> {
    pub search_input: &'a Entity<InputState>,
    pub add_display_name: &'a Entity<InputState>,
    pub add_note: &'a Entity<InputState>,
    pub add_riot_query: &'a Entity<InputState>,
}

/// 排行榜视图交互回调。
pub struct RosterCallbacks {
    pub on_open_record: StrCb,
    pub on_toggle_expand: StrCb,
    pub on_sync_roster: ActionCb,
    pub on_refresh: ActionCb,
    pub on_toggle_add_drawer: ActionCb,
    pub on_open_friends_dock: ActionCb,
    pub on_lookup_riot: ActionCb,
    pub on_create_player: ActionCb,
    pub on_add_current_lcu: ActionCb,
}

/// 渲染排行榜视图。
#[allow(clippy::too_many_arguments)]
pub fn render_roster_view(
    roster: &RosterState,
    historical: bool,
    expanded_player_id: Option<&str>,
    selected_player_id: Option<&str>,
    search_keyword: &str,
    show_add_drawer: bool,
    lookup: &LookupState,
    lookup_query_matches: bool,
    current_lcu: Option<&SummonerSnapshot>,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    sync_running: bool,
    inputs: RosterInputs<'_>,
    palette: Palette,
    density: DensityMetrics,
    cb: RosterCallbacks,
) -> Div {
    let badge_fs = (density.fs_xs - 0.5).max(10.0);
    let roster_puuids: HashSet<&str> = roster
        .players
        .iter()
        .flat_map(|p| p.accounts.iter().map(|a| a.puuid.as_str()))
        .filter(|s| !s.is_empty())
        .collect();

    let (formal, placing) = visible_standings(&roster.players, search_keyword);

    let on_sync = cb.on_sync_roster.clone();
    let on_refresh = cb.on_refresh.clone();
    let on_toggle_add = cb.on_toggle_add_drawer.clone();
    let toolbar = card(palette, density)
        .py(px(if density.is_compact { 8.0 } else { 12.0 }))
        .flex()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .flex_wrap()
                .child(section_title("排行榜", palette, density))
                .child(badge_pill_sized(
                    format!("{} 位玩家", roster.players.len()),
                    palette.bg_elevated,
                    palette.text_secondary,
                    badge_fs,
                ))
                .child(badge_pill_sized(
                    format!(
                        "计分 {} 场 / 收录 {} 场",
                        roster.valid_matches, roster.total_matches
                    ),
                    palette.bg_elevated,
                    palette.text_secondary,
                    badge_fs,
                ))
                .child(badge_pill_sized(
                    "满 10 场计入正式榜",
                    palette.accent_soft,
                    palette.accent,
                    badge_fs,
                ))
                .when(!historical && !roster.pending_puuids.is_empty(), |el| {
                    let count = roster.pending_puuids.len();
                    el.child(
                        div()
                            .id("ros-pending-badge")
                            .tooltip(|w, cx| {
                                Tooltip::new("已有账号变更提交至草稿区，需管理员在管理页试算并发布")
                                    .build(w, cx)
                            })
                            .child(badge_pill_sized(
                                format!("待发布 {count} 人"),
                                palette.amber_soft,
                                palette.amber,
                                badge_fs,
                            )),
                    )
                })
                .when(!historical, |el| {
                    el.children(roster.rating_task().and_then(|task| {
                        (task.is_pending() || task.status == "failed").then(|| {
                            rating_work_badge(RatingWork::automatic(Some(task)), palette, badge_fs)
                        })
                    }))
                })
                .when(!roster.run_id.is_empty(), |el| {
                    let tip = format!(
                        "评分规则 {}\n发布批次 {}",
                        roster.rule_version, roster.run_id
                    );
                    el.child(
                        div()
                            .id("ros-version")
                            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                            .child(badge_pill_sized(
                                roster.rule_version.clone(),
                                palette.bg_elevated,
                                palette.text_muted,
                                badge_fs,
                            )),
                    )
                })
                .when(roster.from_offline_cache, |el| {
                    el.child(badge_pill_sized(
                        "离线快照",
                        palette.amber_soft,
                        palette.amber,
                        badge_fs,
                    ))
                }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .w(px(if density.is_compact { 188.0 } else { 220.0 }))
                        .child(
                            Input::new(inputs.search_input)
                                .h(px(density.input_h))
                                .prefix(
                                    Icon::new(IconName::Search)
                                        .size(px(13.0))
                                        .text_color(palette.text_muted),
                                )
                                .cleanable(true),
                        ),
                )
                .when(can_add_member, |el| {
                    el.child(action_btn(
                        "ros-toggle-add-btn",
                        if show_add_drawer {
                            "收起添加"
                        } else {
                            "+ 添加成员"
                        },
                        if show_add_drawer {
                            palette.accent_soft
                        } else {
                            palette.bg_elevated
                        },
                        if show_add_drawer {
                            palette.accent
                        } else {
                            palette.text_primary
                        },
                        palette.bg_hover,
                        if show_add_drawer {
                            palette.accent
                        } else {
                            palette.border
                        },
                        density,
                        move |w, cx| on_toggle_add(w, cx),
                    ))
                })
                .child(action_btn(
                    "ros-refresh-btn",
                    "刷新",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    density,
                    move |w, cx| on_refresh(w, cx),
                ))
                .when(!historical, |el| {
                    el.child(action_btn(
                        "ros-sync-all-btn",
                        if sync_running {
                            "同步中..."
                        } else {
                            "一键同步全名单"
                        },
                        palette.accent,
                        palette.accent_fg,
                        palette.accent_hover,
                        palette.accent,
                        density,
                        move |w, cx| {
                            if !sync_running {
                                on_sync(w, cx);
                            }
                        },
                    ))
                }),
        );

    let mut root = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(density.gap))
        .child(toolbar);

    if let Some(err) = &roster.error {
        root = root.child(
            card(palette, density)
                .border_color(palette.red)
                .bg(palette.red_soft)
                .py_2()
                .text_size(px(density.fs_sm))
                .text_color(palette.red)
                .child(err.clone()),
        );
    }

    if can_add_member && show_add_drawer {
        root = root.child(render_add_member_drawer(
            lookup,
            lookup_query_matches,
            current_lcu,
            &roster_puuids,
            enrolling_puuids,
            roster,
            inputs.add_display_name,
            inputs.add_note,
            inputs.add_riot_query,
            palette,
            density,
            &cb,
        ));
    }

    if formal.is_empty() && placing.is_empty() {
        return root.child(
            card(palette, density)
                .py_8()
                .flex()
                .justify_center()
                .text_size(px(density.fs_sm))
                .text_color(palette.text_muted)
                .child(if roster.loading {
                    "正在加载排行榜..."
                } else {
                    "暂无匹配的玩家"
                }),
        );
    }

    let v3 = is_v3(&roster.rule_version);
    let header = div()
        .px_3()
        .py(px(if density.is_compact { 6.0 } else { 9.0 }))
        .bg(palette.bg_elevated)
        .flex()
        .items_center()
        .gap_2()
        .text_size(px(density.fs_xs))
        .font_weight(FontWeight::MEDIUM)
        .text_color(palette.text_muted)
        .child(div().w(px(36.0)).child("#"))
        .child(div().flex_1().min_w(px(140.0)).child("玩家 / Riot ID"))
        .child(
            div()
                .id("client-status-help")
                .w(px(78.))
                .child("客户端")
                .tooltip(|w, cx| {
                    Tooltip::new(format!(
                        "任一绑定账号上报即标记，展开账号可逐个查看。\n{CLIENT_REPORT_TIP}"
                    ))
                    .build(w, cx)
                }),
        )
        .child(div().w(px(76.0)).child("能力分"))
        .child(div().w(px(76.0)).child("定级"))
        .child(div().w(px(62.0)).child("可信度"))
        .child(div().w(px(62.0)).child("平均贡献"))
        .child(div().w(px(76.0)).child("场次 / 战绩"))
        .child(div().w(px(56.0)).child("胜率"))
        .child(div().w(px(52.0)).child("KDA"))
        .child(div().w(px(64.0)).child("上次计分"))
        .child(div().w(px(116.0)).child("操作"));

    let mut table_inner = div()
        .w_full()
        .min_w(px(1026.0))
        .flex()
        .flex_col()
        .child(header);

    if formal.is_empty() {
        table_inner = table_inner.child(
            div()
                .px_3()
                .py_4()
                .border_t_1()
                .border_color(palette.border)
                .text_size(px(density.fs_sm))
                .text_color(palette.text_muted)
                .child("暂无符合筛选条件的正式榜玩家"),
        );
    } else {
        table_inner = table_inner.children(formal.iter().enumerate().map(|(idx, p)| {
            let expanded = expanded_player_id == Some(p.id.as_str());
            let selected = selected_player_id == Some(p.id.as_str());
            render_player_row(
                idx,
                &roster.client_puuids,
                p,
                v3,
                expanded,
                selected,
                palette,
                density,
                &cb,
            )
        }));
    }

    let placing_divider = div()
        .px_3()
        .py(px(if density.is_compact { 6.0 } else { 8.0 }))
        .bg(palette.bg_elevated)
        .border_t_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_between()
        .text_size(px(density.fs_xs))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.amber)
                .child("未入榜 · 能力分仍随计分对局更新"),
        )
        .child(
            div()
                .text_color(palette.text_muted)
                .child(format!("{} 人", placing.len())),
        );
    table_inner = table_inner.child(placing_divider);

    if placing.is_empty() {
        table_inner = table_inner.child(
            div()
                .px_3()
                .py_3()
                .border_t_1()
                .border_color(palette.border)
                .text_size(px(density.fs_sm))
                .text_color(palette.text_muted)
                .child("暂无符合筛选条件的未入榜玩家"),
        );
    } else {
        table_inner = table_inner.children(placing.iter().enumerate().map(|(idx, p)| {
            let expanded = expanded_player_id == Some(p.id.as_str());
            let selected = selected_player_id == Some(p.id.as_str());
            render_player_row(
                idx,
                &roster.client_puuids,
                p,
                v3,
                expanded,
                selected,
                palette,
                density,
                &cb,
            )
        }));
    }

    let table = card(palette, density)
        .p_0()
        .overflow_hidden()
        .child(div().w_full().overflow_x_scrollbar().child(table_inner));

    root.child(table)
}

pub(crate) const CLIENT_REPORT_TIP: &str = "基于客户端主动上报，服务端不校验账号归属。\n有上报记录不等于当前在线或仍安装，未确认也不代表未安装。";

pub(crate) fn client_badge(seen: bool, palette: Palette, fs: f32) -> Div {
    let (text, bg, fg) = if seen {
        ("已上报", palette.green_soft, palette.green)
    } else {
        ("未确认", palette.bg_elevated, palette.text_muted)
    };
    badge_pill_sized(text, bg, fg, fs).flex_shrink_0()
}

pub(crate) fn has_client(p: &PlayerProfile, seen: &HashSet<String>) -> bool {
    p.accounts.iter().any(|a| seen.contains(&a.puuid))
}

#[allow(clippy::too_many_arguments)]
fn render_player_row(
    idx: usize,
    seen: &HashSet<String>,
    p: &PlayerProfile,
    v3: bool,
    expanded: bool,
    selected: bool,
    palette: Palette,
    density: DensityMetrics,
    cb: &RosterCallbacks,
) -> Div {
    let badge_fs = (density.fs_xs - 0.5).max(10.0);
    let (conf_label, conf_color) = confidence_badge(p.rating.confidence, palette);
    let is_formal = p.rating.rank.is_some();
    let mut confidence_tip = format!(
        "历史可信度 {:.1}% · {} 场计分对局\n不同对手阵容 {} 种 · 能力不确定性 σ {:.2}",
        p.rating.history_confidence * 100.0,
        p.rating.games_count,
        p.rating.distinct_opponents,
        p.rating.sigma
    );
    if !v3 {
        confidence_tip.push_str("\n可信度用于确定胜负权重，不影响上榜资格。");
    }
    let (delta_text, delta_color) = delta_display(last_rated_delta(&p.rating), palette);

    let primary_acc = p
        .accounts
        .iter()
        .find(|a| a.is_primary)
        .or_else(|| p.accounts.first())
        .map(|a| {
            if a.tag_line.is_empty() {
                a.game_name.clone()
            } else {
                format!("{}#{}", a.game_name, a.tag_line)
            }
        })
        .unwrap_or_else(|| "未绑定账号".to_string());

    let rank_cell = if let Some(rank) = p.rating.rank {
        div()
            .w(px(if density.is_compact { 24.0 } else { 26.0 }))
            .h(px(if density.is_compact { 24.0 } else { 26.0 }))
            .rounded(px(density.radius))
            .bg(if rank == 1 {
                palette.accent_soft
            } else {
                palette.bg_elevated
            })
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(density.fs_xs))
            .font_weight(FontWeight::BOLD)
            .text_color(if rank == 1 {
                palette.accent
            } else {
                palette.text_secondary
            })
            .child(rank.to_string())
    } else {
        div()
            .text_size(px(density.fs_xs))
            .text_color(palette.text_muted)
            .child("—")
    };

    let score_cell = div()
        .w(px(76.0))
        .text_size(px(density.fs_base))
        .font_weight(FontWeight::BOLD)
        .text_color(if is_formal {
            palette.accent
        } else {
            palette.text_secondary
        })
        .child(p.rating.display_score.to_string());

    let row_key = if is_formal { "ros-f" } else { "ros-p" };
    let pid_open = p.id.clone();
    let on_open = cb.on_open_record.clone();
    let pid_exp = p.id.clone();
    let on_exp = cb.on_toggle_expand.clone();

    let row = div()
        .px_3()
        .py(px(density.row_py))
        .flex()
        .items_center()
        .gap_2()
        .border_t_1()
        .border_color(palette.border)
        .bg(if selected {
            palette.accent_soft
        } else {
            palette.bg_card
        })
        .when(!selected, |el| el.hover(|s| s.bg(palette.bg_hover)))
        .child(div().w(px(36.0)).child(rank_cell))
        .child(
            div()
                .flex_1()
                .min_w(px(140.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(density.fs_sm))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .truncate()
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
                        .when(v3, |el| {
                            let tip =
                                format!("{}\n奖励独立于能力、排名和分队。", streak_text(&p.rating));
                            el.child(
                                div()
                                    .id((
                                        if is_formal {
                                            "ros-streak-f"
                                        } else {
                                            "ros-streak-p"
                                        },
                                        idx,
                                    ))
                                    .flex_shrink_0()
                                    .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
                                    .child(badge_pill_sized(
                                        format!("连胜 {}", p.rating.current_streak),
                                        palette.bg_elevated,
                                        palette.text_secondary,
                                        badge_fs,
                                    )),
                            )
                        }),
                )
                .child(
                    div()
                        .text_size(px((density.fs_xs - 0.5).max(10.0)))
                        .text_color(palette.text_muted)
                        .truncate()
                        .child(format!("{primary_acc} · {} 账号", p.accounts.len())),
                ),
        )
        .child(
            div()
                .id((
                    if is_formal {
                        "ros-client-f"
                    } else {
                        "ros-client-p"
                    },
                    idx,
                ))
                .w(px(78.))
                .tooltip(|w, cx| Tooltip::new(CLIENT_REPORT_TIP).build(w, cx))
                .child(client_badge(has_client(p, seen), palette, badge_fs)),
        )
        .child(score_cell)
        .child(div().w(px(76.0)).child(badge_pill_sized(
            if is_formal {
                conf_label.to_string()
            } else {
                format!("{conf_label} {}", placement_text(p.rating.games_count))
            },
            palette.bg_elevated,
            conf_color,
            badge_fs,
        )))
        .child(
            div()
                .id((
                    if is_formal {
                        "ros-history"
                    } else {
                        "ros-placement"
                    },
                    idx,
                ))
                .w(px(62.0))
                .text_size(px(density.fs_sm))
                .text_color(palette.text_secondary)
                .tooltip(move |w, cx| Tooltip::new(confidence_tip.clone()).build(w, cx))
                .child(format!("{:.0}%", p.rating.history_confidence * 100.0)),
        )
        .child(
            div()
                .w(px(62.0))
                .text_size(px(density.fs_sm))
                .text_color(palette.text_primary)
                .child(contribution_text(p.rating.average_contribution, v3)),
        )
        .child(
            div()
                .w(px(76.0))
                .text_size(px(density.fs_sm))
                .text_color(palette.text_primary)
                .flex()
                .flex_col()
                .child(format!("{} 场", p.rating.games_count))
                .child(
                    div()
                        .text_size(px(badge_fs))
                        .text_color(palette.text_muted)
                        .child(format!("{}胜 {}负", p.rating.wins, p.rating.losses)),
                ),
        )
        .child(
            div()
                .w(px(56.0))
                .text_size(px(density.fs_sm))
                .text_color(palette.text_secondary)
                .child(win_rate_text(&p.stats, 1)),
        )
        .child(
            div()
                .w(px(52.0))
                .text_size(px(density.fs_sm))
                .text_color(palette.text_secondary)
                .child(kda_average_text(&p.stats)),
        )
        .child(
            div()
                .w(px(64.0))
                .text_size(px(density.fs_sm))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(delta_color)
                .child(delta_text),
        )
        .child(
            div()
                .w(px(116.0))
                .flex()
                .items_center()
                .gap_1()
                .child(action_btn(
                    (row_key, idx),
                    "战绩",
                    palette.accent_soft,
                    palette.accent,
                    palette.bg_hover,
                    palette.accent,
                    density,
                    move |w, cx| on_open(pid_open.clone(), w, cx),
                ))
                .child(action_btn(
                    (if is_formal { "ros-fx" } else { "ros-px" }, idx),
                    if expanded { "收起" } else { "账号" },
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    density,
                    move |w, cx| on_exp(pid_exp.clone(), w, cx),
                )),
        );

    let mut container = div().flex().flex_col().child(row);
    if expanded {
        let detail = div()
            .px_4()
            .py(px(10.0))
            .bg(palette.bg_elevated)
            .border_t_1()
            .border_color(palette.border)
            .flex()
            .flex_col()
            .gap(px(6.0))
            .when_some(super::seasons::season_rating_text(&p.rating), |el, text| {
                el.child(
                    div()
                        .text_color(palette.text_secondary)
                        .text_size(px(density.fs_xs))
                        .child(text),
                )
            })
            .children(p.accounts.iter().enumerate().map(|(i, acc)| {
                let label = if acc.tag_line.is_empty() {
                    acc.game_name.clone()
                } else {
                    format!("{}#{}", acc.game_name, acc.tag_line)
                };
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_size(px(density.fs_xs))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(badge_pill_sized(
                                if acc.is_primary { "主号" } else { "小号" },
                                palette.accent_soft,
                                palette.accent,
                                badge_fs,
                            ))
                            .child(
                                client_badge(seen.contains(&acc.puuid), palette, badge_fs)
                                    .id(("ros-account-client", i))
                                    .tooltip(|w, cx| Tooltip::new(CLIENT_REPORT_TIP).build(w, cx)),
                            )
                            .child(div().text_color(palette.text_primary).child(label))
                            .child(
                                div()
                                    .text_color(palette.text_muted)
                                    .child(acc.platform_id.clone()),
                            )
                            .child(
                                div()
                                    .text_color(palette.text_muted)
                                    .child(acc.puuid.clone()),
                            ),
                    )
            }));
        container = container.child(detail);
    }
    container
}

#[allow(clippy::too_many_arguments)]
fn render_add_member_drawer(
    lookup: &LookupState,
    lookup_query_matches: bool,
    current_lcu: Option<&SummonerSnapshot>,
    roster_puuids: &HashSet<&str>,
    enrolling_puuids: &HashSet<String>,
    roster: &RosterState,
    display_name: &Entity<InputState>,
    note: &Entity<InputState>,
    riot_query: &Entity<InputState>,
    palette: Palette,
    density: DensityMetrics,
    cb: &RosterCallbacks,
) -> Div {
    let badge_fs = (density.fs_xs - 0.5).max(10.0);
    let on_lookup = cb.on_lookup_riot.clone();
    let on_create = cb.on_create_player.clone();
    let on_add_self = cb.on_add_current_lcu.clone();
    let on_open_friends = cb.on_open_friends_dock.clone();
    let on_close = cb.on_toggle_add_drawer.clone();
    let self_work = current_lcu.and_then(|s| roster.enrollment_status(s.puuid.trim()));
    let self_pending = self_work.is_some();
    let can_add_self = current_lcu.is_some_and(|s| {
        !s.puuid.is_empty() && !roster_puuids.contains(s.puuid.as_str()) && !self_pending
    });
    let self_enrolling = current_lcu.is_some_and(|s| enrolling_puuids.contains(s.puuid.as_str()));
    let lookup_enrolling = lookup
        .result
        .as_ref()
        .is_some_and(|s| enrolling_puuids.contains(s.puuid.as_str()));
    let lookup_work = lookup
        .result
        .as_ref()
        .and_then(|s| roster.enrollment_status(s.puuid.trim()));
    let lookup_pending = lookup_work.is_some();
    let can_commit_lookup = !lookup.loading
        && !lookup_enrolling
        && !lookup_pending
        && lookup.result.is_some()
        && lookup_query_matches;

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .text_size(px(density.fs_sm))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.accent)
                .child("快捷添加成员（普通成员与管理员均可用）"),
        )
        .child(
            div()
                .id("ros-add-close")
                .text_size(px(density.fs_xs))
                .text_color(palette.text_muted)
                .cursor_pointer()
                .hover(|s| s.text_color(palette.text_primary))
                .on_click(move |_, w, cx| on_close(w, cx))
                .child("收起"),
        );

    let inputs_row = div()
        .flex()
        .items_center()
        .gap_2()
        .flex_wrap()
        .child(
            div()
                .w(px(136.0))
                .child(Input::new(display_name).h(px(density.input_h))),
        )
        .child(
            div()
                .w(px(136.0))
                .child(Input::new(note).h(px(density.input_h))),
        )
        .child(
            div()
                .w(px(208.0))
                .child(Input::new(riot_query).h(px(density.input_h))),
        )
        .child({
            let lookup_loading = lookup.loading;
            action_btn(
                "ros-lookup-btn",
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
        })
        .child(
            if let Some(work) = lookup_work.filter(|_| lookup_query_matches) {
                rating_work_badge(work, palette, badge_fs).into_any_element()
            } else {
                action_btn(
                    "ros-create-btn",
                    if lookup_enrolling {
                        "加入中..."
                    } else {
                        "新增并绑定"
                    },
                    if can_commit_lookup {
                        palette.accent
                    } else {
                        palette.bg_elevated
                    },
                    if can_commit_lookup {
                        palette.accent_fg
                    } else {
                        palette.text_muted
                    },
                    if can_commit_lookup {
                        palette.accent_hover
                    } else {
                        palette.bg_elevated
                    },
                    if can_commit_lookup {
                        palette.accent
                    } else {
                        palette.border
                    },
                    density,
                    move |w, cx| {
                        if !lookup_enrolling && !lookup_pending {
                            on_create(w, cx);
                        }
                    },
                )
                .into_any_element()
            },
        )
        .when(can_add_self, |el| {
            if self_enrolling {
                el.child(badge_pill_sized(
                    "加入中...",
                    palette.accent_soft,
                    palette.accent,
                    badge_fs,
                ))
            } else {
                let label = current_lcu
                    .map(|s| format!("加入当前账号 ({})", s.full_name()))
                    .unwrap_or_else(|| "加入当前账号".to_string());
                el.child(action_btn(
                    "ros-add-self-btn",
                    label,
                    palette.green_soft,
                    palette.green,
                    palette.bg_hover,
                    palette.green,
                    density,
                    move |w, cx| on_add_self(w, cx),
                ))
            }
        })
        .when_some(self_work, |el, work| {
            el.child(rating_work_badge(work, palette, badge_fs))
        })
        .when(
            current_lcu.is_some() && !can_add_self && !self_pending,
            |el| {
                el.child(badge_pill_sized(
                    "当前账号已在名单",
                    palette.bg_elevated,
                    palette.text_muted,
                    badge_fs,
                ))
            },
        )
        .child(action_btn(
            "ros-open-friends-dock",
            "从右侧好友添加",
            palette.accent_soft,
            palette.accent,
            palette.bg_hover,
            palette.accent,
            density,
            move |w, cx| on_open_friends(w, cx),
        ));

    let mut box_div = card(palette, density)
        .border_color(palette.accent)
        .flex()
        .flex_col()
        .gap(px(density.gap_sm))
        .child(header)
        .child(inputs_row);

    if let Some(snap) = &lookup.result {
        let status_prefix = if lookup_query_matches {
            "已定位待新增账号"
        } else {
            "上次定位账号（输入已变更，请重新点击 LCU 查找）"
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
    if let Some(err) = &lookup.error {
        box_div = box_div.child(
            div()
                .text_size(px(density.fs_xs))
                .text_color(palette.red)
                .child(err.to_string()),
        );
    }
    box_div
}

#[cfg(test)]
mod tests {
    use super::*;
    use zhenxin_core::StatSampleCounts;

    #[test]
    fn missing_and_zero_results_have_distinct_display_values() {
        let mut rating = PlayerRating {
            last_delta: 42,
            ..Default::default()
        };
        assert_eq!(last_rated_delta(&rating), None);
        rating.games_count = 1;
        assert_eq!(last_rated_delta(&rating), Some(42));
        rating.last_delta = 0;
        assert_eq!(last_rated_delta(&rating), Some(0));
        let mut stats = PlayerStats::default();
        assert_eq!(win_rate_text(&stats, 0), "—");
        assert_eq!(kda_average_text(&stats), "—");
        stats.games_count = 1;
        assert_eq!(win_rate_text(&stats, 1), "0.0%");
        assert_eq!(kda_average_text(&stats), "0.00");
        assert_eq!(placement_text(9), "9/10");
        assert_eq!(placement_text(10), "未入榜");
    }

    #[test]
    fn roster_kda_uses_its_own_sample_count() {
        let mut stats = PlayerStats {
            games_count: 10,
            sample_counts: Some(StatSampleCounts {
                kda: 0,
                participation: 7,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert_eq!(kda_average_text(&stats), "—");
        assert_eq!(win_rate_text(&stats, 1), "0.0%");
        stats.sample_counts.as_mut().unwrap().kda = 1;
        assert_eq!(kda_average_text(&stats), "0.00");
    }

    #[test]
    fn search_preserves_published_ranks_ties_and_placement() {
        let profile = |name: &str, rank, score| PlayerProfile {
            display_name: name.to_string(),
            rating: PlayerRating {
                rank,
                display_score: score,
                games_count: 15,
                ..Default::default()
            },
            ..Default::default()
        };
        let players = [
            profile("Team C", Some(8), 1520),
            profile("Team B", Some(6), 1520),
            profile("Team A", Some(6), 1520),
            profile("Team D", None, 1700),
            profile("Other", Some(1), 1800),
        ];
        let (formal, placing) = visible_standings(&players, " team ");
        assert_eq!(formal, vec![&players[1], &players[2], &players[0]]);
        assert_eq!(formal[0].rating.rank, Some(6));
        assert_eq!(placing, vec![&players[3]]);
    }
}
