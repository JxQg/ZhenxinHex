//! 排行榜视图：拆分正式榜（满 10 场有效内战）与定级中区域，内置实时搜索框，
//! 支持快捷添加抽屉、一键同步全名单、展开绑定账号明细与联动右侧好友栏。

use crate::state::{LookupState, RosterState, SummonerSnapshot};
use crate::theme::{DensityMetrics, Palette};
use crate::ui::{badge_pill_sized, confidence_badge};
use crate::views::{action_btn, card, section_title, ActionCb, StrCb};
use gpui::component::input::{Input, InputState};
use gpui::component::scroll::ScrollableElement as _;
use gpui::component::{Icon, IconName};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, px, Div, Entity, FontWeight, InteractiveElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _,
};
use std::collections::HashSet;
use zhenxin_core::{PlayerProfile, MIN_RANKED_GAMES};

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
    let kw = search_keyword.trim().to_lowercase();
    let roster_puuids: HashSet<&str> = roster
        .players
        .iter()
        .flat_map(|p| p.accounts.iter().map(|a| a.puuid.as_str()))
        .filter(|s| !s.is_empty())
        .collect();

    let mut filtered: Vec<&PlayerProfile> = roster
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
    filtered.sort_by(|a, b| {
        b.rating
            .display_score
            .cmp(&a.rating.display_score)
            .then_with(|| b.rating.games_count.cmp(&a.rating.games_count))
            .then_with(|| a.display_name.cmp(&b.display_name))
    });

    let formal: Vec<&PlayerProfile> = filtered
        .iter()
        .copied()
        .filter(|p| p.rating.games_count >= MIN_RANKED_GAMES)
        .collect();
    let placing: Vec<&PlayerProfile> = filtered
        .iter()
        .copied()
        .filter(|p| p.rating.games_count < MIN_RANKED_GAMES)
        .collect();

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
                        "{} / {} 场有效内战",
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
                .when(roster.from_offline_cache, |el| {
                    el.child(badge_pill_sized(
                        "离线缓存",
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
                .child(action_btn(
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
                )),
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
        .child(div().w(px(108.0)).child("评分"))
        .child(div().w(px(66.0)).child("置信度"))
        .child(div().w(px(76.0)).child("战绩"))
        .child(div().w(px(56.0)).child("胜率"))
        .child(div().w(px(52.0)).child("KDA"))
        .child(div().w(px(52.0)).child("上局"))
        .child(div().w(px(116.0)).child("操作"));

    let mut table_inner = div()
        .w_full()
        .min_w(px(760.0))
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
                .child("暂无满 10 场有效内战的正式榜玩家"),
        );
    } else {
        table_inner = table_inner.children(formal.iter().enumerate().map(|(idx, p)| {
            let expanded = expanded_player_id == Some(p.id.as_str());
            let selected = selected_player_id == Some(p.id.as_str());
            render_player_row(idx, true, p, expanded, selected, palette, density, &cb)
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
                .child("定级中（未满 10 场有效内战 · 正常参与内部评分更新）"),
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
                .child("暂无定级中玩家"),
        );
    } else {
        table_inner = table_inner.children(placing.iter().enumerate().map(|(idx, p)| {
            let expanded = expanded_player_id == Some(p.id.as_str());
            let selected = selected_player_id == Some(p.id.as_str());
            render_player_row(idx, false, p, expanded, selected, palette, density, &cb)
        }));
    }

    let table = card(palette, density)
        .p_0()
        .overflow_hidden()
        .child(div().w_full().overflow_x_scrollbar().child(table_inner));

    root.child(table)
}

#[allow(clippy::too_many_arguments)]
fn render_player_row(
    idx: usize,
    is_formal: bool,
    p: &PlayerProfile,
    expanded: bool,
    selected: bool,
    palette: Palette,
    density: DensityMetrics,
    cb: &RosterCallbacks,
) -> Div {
    let badge_fs = (density.fs_xs - 0.5).max(10.0);
    let (conf_label, conf_color) = confidence_badge(p.rating.confidence, palette);
    let win_rate = p.stats.win_rate * 100.0;
    let (delta_text, delta_color) = if p.rating.last_delta > 0 {
        (format!("+{}", p.rating.last_delta), palette.green)
    } else if p.rating.last_delta < 0 {
        (p.rating.last_delta.to_string(), palette.red)
    } else {
        ("—".to_string(), palette.text_muted)
    };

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

    let rank_cell = if is_formal {
        div()
            .w(px(if density.is_compact { 24.0 } else { 26.0 }))
            .h(px(if density.is_compact { 24.0 } else { 26.0 }))
            .rounded(px(density.radius))
            .bg(if idx == 0 {
                palette.accent_soft
            } else {
                palette.bg_elevated
            })
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(density.fs_xs))
            .font_weight(FontWeight::BOLD)
            .text_color(if idx == 0 {
                palette.accent
            } else {
                palette.text_secondary
            })
            .child((idx + 1).to_string())
    } else {
        div()
            .text_size(px(density.fs_xs))
            .text_color(palette.text_muted)
            .child("—")
    };

    let score_cell = if is_formal {
        div()
            .w(px(108.0))
            .text_size(px(density.fs_base))
            .font_weight(FontWeight::BOLD)
            .text_color(palette.accent)
            .child(p.rating.display_score.to_string())
    } else {
        div().w(px(108.0)).child(badge_pill_sized(
            format!("定级中 {}/{MIN_RANKED_GAMES}", p.rating.games_count),
            palette.amber_soft,
            palette.amber,
            badge_fs,
        ))
    };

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
        .child(score_cell)
        .child(div().w(px(66.0)).child(badge_pill_sized(
            conf_label,
            palette.bg_elevated,
            conf_color,
            badge_fs,
        )))
        .child(
            div()
                .w(px(76.0))
                .text_size(px(density.fs_sm))
                .text_color(palette.text_primary)
                .child(format!("{}W {}L", p.rating.wins, p.rating.losses)),
        )
        .child(
            div()
                .w(px(56.0))
                .text_size(px(density.fs_sm))
                .text_color(palette.text_secondary)
                .child(format!("{win_rate:.1}%")),
        )
        .child(
            div()
                .w(px(52.0))
                .text_size(px(density.fs_sm))
                .text_color(palette.text_secondary)
                .child(format!("{:.2}", p.stats.kda)),
        )
        .child(
            div()
                .w(px(52.0))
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
            .children(p.accounts.iter().map(|acc| {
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
    let can_add_self = current_lcu
        .is_some_and(|s| !s.puuid.is_empty() && !roster_puuids.contains(s.puuid.as_str()));
    let self_enrolling = current_lcu.is_some_and(|s| enrolling_puuids.contains(s.puuid.as_str()));
    let lookup_enrolling = lookup
        .result
        .as_ref()
        .is_some_and(|s| enrolling_puuids.contains(s.puuid.as_str()));
    let can_commit_lookup =
        !lookup.loading && !lookup_enrolling && lookup.result.is_some() && lookup_query_matches;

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
        .child(action_btn(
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
                if !lookup_enrolling {
                    on_create(w, cx);
                }
            },
        ))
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
        .when(current_lcu.is_some() && !can_add_self, |el| {
            el.child(badge_pill_sized(
                "当前账号已在名单",
                palette.bg_elevated,
                palette.text_muted,
                badge_fs,
            ))
        })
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
