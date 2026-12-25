//! 可拖拽调宽、可折叠左侧「服务器玩家列表」组件。
//!
//! 顶部内置实时搜索框与本机账号置顶卡片；主体采用紧凑卡片行展示排名/首字徽标、
//! 玩家名、胜率与战绩（或定级进度）以及右侧醒目分数与上局涨跌角标。

use crate::state::SummonerSnapshot;
use crate::theme::{DensityMetrics, Palette};
use crate::ui::badge_pill_sized;
use gpui::component::input::{Input, InputState};
use gpui::component::scroll::ScrollableElement as _;
use gpui::component::{Icon, IconName};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, px, App, Div, Entity, FontWeight, Hsla, InteractiveElement as _, IntoElement as _,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window,
};
use gpui_rsx::rsx;
use std::collections::HashSet;
use zhenxin_core::{PlayerProfile, MIN_RANKED_GAMES};

fn name_initial(name: &str) -> String {
    name.chars()
        .find(|c| !c.is_whitespace())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_string())
}

fn delta_badge(delta: i32, palette: Palette, fs: f32) -> Option<Div> {
    if delta == 0 {
        return None;
    }
    let (text, fg) = if delta > 0 {
        (format!("+{delta}"), palette.green)
    } else {
        (format!("{delta}"), palette.red)
    };
    Some(
        div()
            .text_size(px(fs))
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .child(text),
    )
}

fn rank_avatar(
    rank: Option<usize>,
    initial: String,
    is_active: bool,
    palette: Palette,
    density: DensityMetrics,
) -> Div {
    let box_sz = if density.is_compact { 24.0 } else { 28.0 };
    let (bg, fg, label): (Hsla, Hsla, String) = match rank {
        Some(1) => (palette.amber_soft, palette.amber, "#1".to_string()),
        Some(2) => (palette.bg_hover, palette.silver, "#2".to_string()),
        Some(3) => (palette.blue_soft, palette.blue, "#3".to_string()),
        Some(n) => (
            if is_active {
                palette.accent_soft
            } else {
                palette.bg_elevated
            },
            if is_active {
                palette.accent
            } else {
                palette.text_secondary
            },
            format!("#{n}"),
        ),
        None => (
            if is_active {
                palette.accent_soft
            } else {
                palette.bg_elevated
            },
            if is_active {
                palette.accent
            } else {
                palette.text_muted
            },
            initial,
        ),
    };
    div()
        .w(px(box_sz))
        .h(px(box_sz))
        .flex_shrink_0()
        .rounded(px(density.radius))
        .border_1()
        .border_color(if is_active {
            palette.accent
        } else {
            palette.border
        })
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px((density.fs_xs - 0.5).max(10.0)))
        .font_weight(FontWeight::BOLD)
        .text_color(fg)
        .child(label)
}

fn format_player_subline(p: &PlayerProfile) -> String {
    let is_ranked = p.rating.games_count >= MIN_RANKED_GAMES;
    if is_ranked {
        let total = p.rating.wins + p.rating.losses;
        let wr = if total > 0 {
            (p.rating.wins as f64 / total as f64) * 100.0
        } else {
            0.0
        };
        format!("胜率 {wr:.0}% · {}W {}L", p.rating.wins, p.rating.losses)
    } else if p.rating.games_count > 0 {
        format!(
            "定级 {}/{MIN_RANKED_GAMES} · {}W {}L",
            p.rating.games_count, p.rating.wins, p.rating.losses
        )
    } else {
        format!("定级 0/{MIN_RANKED_GAMES}")
    }
}

/// 渲染可调宽左侧「服务器玩家列表」。
#[allow(clippy::too_many_arguments)]
pub fn render_roster_rail(
    width: f32,
    players: &[PlayerProfile],
    lcu_summoner: Option<&SummonerSnapshot>,
    selected_player_id: Option<&str>,
    highlight_selection: bool,
    search_input: &Entity<InputState>,
    search_keyword: &str,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    palette: Palette,
    density: DensityMetrics,
    on_select_player: impl Fn(String, &mut Window, &mut App) + Clone + 'static,
    on_select_self: impl Fn(String, &mut Window, &mut App) + 'static,
    on_add_self: impl Fn(&mut Window, &mut App) + 'static,
    on_quick_add: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    let kw = search_keyword.trim().to_lowercase();
    let self_player = lcu_summoner.filter(|s| !s.puuid.is_empty()).and_then(|s| {
        players
            .iter()
            .find(|p| p.accounts.iter().any(|a| a.puuid == s.puuid))
    });
    let self_player_id = self_player.map(|p| p.id.as_str());

    // 先计算全量正式榜排名映射，保证搜索过滤后仍展示真实名次
    let mut ranked_all: Vec<&PlayerProfile> = players
        .iter()
        .filter(|p| p.rating.games_count >= MIN_RANKED_GAMES)
        .collect();
    ranked_all.sort_by(|a, b| {
        b.rating
            .display_score
            .cmp(&a.rating.display_score)
            .then_with(|| b.rating.games_count.cmp(&a.rating.games_count))
            .then_with(|| a.display_name.cmp(&b.display_name))
    });
    let rank_of = |id: &str| -> Option<usize> {
        ranked_all
            .iter()
            .position(|p| p.id == id)
            .map(|idx| idx + 1)
    };

    let mut sorted: Vec<&PlayerProfile> = players
        .iter()
        .filter(|p| self_player_id != Some(p.id.as_str()))
        .filter(|p| matches_keyword(p, &kw))
        .collect();
    sorted.sort_by(|a, b| {
        let a_ranked = a.rating.games_count >= MIN_RANKED_GAMES;
        let b_ranked = b.rating.games_count >= MIN_RANKED_GAMES;
        b_ranked
            .cmp(&a_ranked)
            .then_with(|| b.rating.display_score.cmp(&a.rating.display_score))
            .then_with(|| b.rating.games_count.cmp(&a.rating.games_count))
            .then_with(|| a.display_name.cmp(&b.display_name))
    });

    let self_matched = self_player.is_some_and(|p| matches_keyword(p, &kw));
    let total_shown = sorted.len() + usize::from(self_matched);
    let pad_x = if density.is_compact { 8.0 } else { 10.0 };
    let item_py = if density.is_compact { 5.0 } else { 8.0 };
    let sub_fs = (density.fs_xs - 1.0).max(10.0);

    let header = rsx! {
        <div
            class="flex items-center justify-between flex-shrink-0"
            px={px(pad_x)}
            py={px(if density.is_compact { 8.0 } else { 10.0 })}
            border_b_1
            border_color={palette.border}
        >
            <div
                text_size={px(density.fs_sm)}
                font_weight={FontWeight::SEMIBOLD}
                text_color={palette.text_primary}
            >
                {"服务器玩家列表"}
            </div>
            <div text_size={px(density.fs_xs)} text_color={palette.text_muted}>
                {format!("{total_shown}人")}
            </div>
        </div>
    };

    let search_bar = div()
        .flex_shrink_0()
        .px(px(pad_x))
        .pt(px(if density.is_compact { 6.0 } else { 8.0 }))
        .pb(px(if density.is_compact { 4.0 } else { 6.0 }))
        .child(
            Input::new(search_input)
                .h(px(density.input_h))
                .prefix(
                    Icon::new(IconName::Search)
                        .size(px(13.0))
                        .text_color(palette.text_muted),
                )
                .cleanable(true),
        );

    let pinned_section = if let Some(sp) = self_player {
        let is_active = highlight_selection && selected_player_id == Some(sp.id.as_str());
        let is_ranked = sp.rating.games_count >= MIN_RANKED_GAMES;
        let pid = sp.id.clone();
        let sub_text = format_player_subline(sp);
        let score_text = if is_ranked {
            sp.rating.display_score.to_string()
        } else {
            "定级中".to_string()
        };
        let delta_el = if is_ranked {
            delta_badge(sp.rating.last_delta, palette, sub_fs)
        } else {
            None
        };
        let avatar = rank_avatar(
            rank_of(&sp.id),
            name_initial(&sp.display_name),
            is_active,
            palette,
            density,
        );
        Some(
            div()
                .flex_shrink_0()
                .px(px(pad_x))
                .pb(px(if density.is_compact { 6.0 } else { 8.0 }))
                .flex()
                .flex_col()
                .gap(px(if density.is_compact { 5.0 } else { 8.0 }))
                .child(
                    div()
                        .id("rail-self-player")
                        .w_full()
                        .px(px(if density.is_compact { 7.0 } else { 9.0 }))
                        .py(px(item_py))
                        .rounded(px(density.radius))
                        .border_1()
                        .border_color(if is_active {
                            palette.accent
                        } else {
                            palette.border_strong
                        })
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .bg(if is_active {
                            palette.accent_soft
                        } else {
                            palette.bg_card
                        })
                        .when(!is_active, |el| el.hover(|s| s.bg(palette.bg_hover)))
                        .on_click(move |_, window, cx| on_select_self(pid.clone(), window, cx))
                        .child(avatar)
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .min_w_0()
                                        .child(
                                            div()
                                                .text_size(px(density.fs_sm))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(if is_active {
                                                    palette.accent
                                                } else {
                                                    palette.text_primary
                                                })
                                                .truncate()
                                                .child(sp.display_name.clone()),
                                        )
                                        .child(div().flex_shrink_0().child(badge_pill_sized(
                                            "本机",
                                            palette.accent_soft,
                                            palette.accent,
                                            sub_fs,
                                        ))),
                                )
                                .child(
                                    div()
                                        .text_size(px(sub_fs))
                                        .text_color(palette.text_muted)
                                        .truncate()
                                        .child(sub_text),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .flex_col()
                                .items_end()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .text_size(px(if is_ranked {
                                            density.fs_sm
                                        } else {
                                            sub_fs
                                        }))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(if !is_ranked {
                                            palette.amber
                                        } else if is_active {
                                            palette.accent
                                        } else {
                                            palette.text_primary
                                        })
                                        .child(score_text),
                                )
                                .when_some(delta_el, |el, d| el.child(d)),
                        ),
                )
                .child(div().mx(px(2.0)).h(px(1.0)).bg(palette.border_strong)),
        )
    } else {
        lcu_summoner.filter(|s| !s.puuid.is_empty()).map(|me| {
            div()
                .flex_shrink_0()
                .px(px(pad_x))
                .pb(px(if density.is_compact { 6.0 } else { 8.0 }))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(item_py))
                        .rounded(px(density.radius))
                        .border_1()
                        .border_color(palette.border_strong)
                        .bg(palette.bg_card)
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .min_w_0()
                                .child(div().flex_shrink_0().child(badge_pill_sized(
                                    "本机",
                                    palette.accent_soft,
                                    palette.accent,
                                    sub_fs,
                                )))
                                .child(
                                    div()
                                        .text_size(px(density.fs_sm))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.text_primary)
                                        .truncate()
                                        .child(me.full_name()),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .text_size(px(sub_fs))
                                .child(div().text_color(palette.text_muted).child("未入名单"))
                                .when(can_add_member, |el| {
                                    if enrolling_puuids.contains(me.puuid.as_str()) {
                                        el.child(badge_pill_sized(
                                            "加入中...",
                                            palette.accent_soft,
                                            palette.accent,
                                            sub_fs,
                                        ))
                                    } else {
                                        el.child(
                                            div()
                                                .id("rail-enroll-self")
                                                .px(px(6.0))
                                                .py(px(2.0))
                                                .rounded(px(density.radius))
                                                .bg(palette.accent)
                                                .text_color(palette.accent_fg)
                                                .font_weight(FontWeight::MEDIUM)
                                                .cursor_pointer()
                                                .hover(|s| s.bg(palette.accent_hover))
                                                .on_click(move |_, w, cx| on_add_self(w, cx))
                                                .child("+ 加入"),
                                        )
                                    }
                                }),
                        ),
                )
                .child(div().mx(px(2.0)).h(px(1.0)).bg(palette.border_strong))
        })
    };

    let list = if sorted.is_empty() {
        div()
            .flex_1()
            .min_h_0()
            .p_3()
            .text_size(px(density.fs_sm))
            .text_color(palette.text_muted)
            .child(if players.is_empty() {
                "暂无服务器玩家"
            } else if self_player.is_some() && kw.is_empty() {
                "暂无其他玩家"
            } else {
                "无匹配玩家"
            })
            .into_any_element()
    } else {
        div()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .px(px(pad_x))
            .pb(px(pad_x))
            .flex()
            .flex_col()
            .gap(px(if density.is_compact { 4.0 } else { 6.0 }))
            .children(sorted.into_iter().enumerate().map(|(idx, p)| {
                let is_active = highlight_selection && selected_player_id == Some(p.id.as_str());
                let is_ranked = p.rating.games_count >= MIN_RANKED_GAMES;
                let pid = p.id.clone();
                let cb = on_select_player.clone();
                let sub_text = format_player_subline(p);
                let score_text = if is_ranked {
                    p.rating.display_score.to_string()
                } else {
                    "定级中".to_string()
                };
                let delta_el = if is_ranked {
                    delta_badge(p.rating.last_delta, palette, sub_fs)
                } else {
                    None
                };
                let avatar = rank_avatar(
                    rank_of(&p.id),
                    name_initial(&p.display_name),
                    is_active,
                    palette,
                    density,
                );

                div()
                    .id(("rail-player", idx))
                    .w_full()
                    .px(px(if density.is_compact { 7.0 } else { 9.0 }))
                    .py(px(item_py))
                    .rounded(px(density.radius))
                    .border_1()
                    .border_color(if is_active {
                        palette.accent
                    } else {
                        palette.border
                    })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .bg(if is_active {
                        palette.accent_soft
                    } else {
                        palette.bg_card
                    })
                    .when(!is_active, |el| {
                        el.hover(|s| s.bg(palette.bg_hover).border_color(palette.border_strong))
                    })
                    .on_click(move |_, window, cx| cb(pid.clone(), window, cx))
                    .child(avatar)
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(
                                div()
                                    .text_size(px(density.fs_sm))
                                    .font_weight(if is_active {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if is_active {
                                        palette.accent
                                    } else {
                                        palette.text_primary
                                    })
                                    .truncate()
                                    .child(p.display_name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(sub_fs))
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child(sub_text),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_size(px(if is_ranked { density.fs_sm } else { sub_fs }))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(if !is_ranked {
                                        palette.amber
                                    } else if is_active {
                                        palette.accent
                                    } else {
                                        palette.text_primary
                                    })
                                    .child(score_text),
                            )
                            .when_some(delta_el, |el, d| el.child(d)),
                    )
            }))
            .into_any_element()
    };

    let footer = div()
        .px(px(pad_x))
        .py(px(if density.is_compact { 6.0 } else { 8.0 }))
        .border_t_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_between()
        .text_size(px(density.fs_xs))
        .child(div().text_color(palette.text_muted).child("满 10 场入榜"))
        .when(can_add_member, |el| {
            el.child(
                div()
                    .id("rail-quick-add")
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(density.radius))
                    .cursor_pointer()
                    .bg(palette.accent_soft)
                    .text_color(palette.accent)
                    .font_weight(FontWeight::MEDIUM)
                    .hover(|s| s.bg(palette.bg_hover))
                    .on_click(move |_, window, cx| on_quick_add(window, cx))
                    .child("+ 成员"),
            )
        });

    div()
        .w(px(width))
        .h_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .bg(palette.bg_chrome)
        .border_r_1()
        .border_color(palette.border)
        .child(header)
        .child(search_bar)
        .when_some(pinned_section, |el, s| el.child(s))
        .child(list)
        .child(footer)
}

fn matches_keyword(p: &PlayerProfile, kw: &str) -> bool {
    if kw.is_empty() {
        return true;
    }
    if p.display_name.to_lowercase().contains(kw) || p.note.to_lowercase().contains(kw) {
        return true;
    }
    p.accounts.iter().any(|a| {
        format!("{}#{}", a.game_name, a.tag_line)
            .to_lowercase()
            .contains(kw)
    })
}
