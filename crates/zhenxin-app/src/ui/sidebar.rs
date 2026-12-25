//! 可拖拽调宽、可折叠左侧「花名册速切栏」组件。
//!
//! 顶部固定置顶当前 LCU 登录的本机账号，并以强化分割线与花名册主体区隔；
//! 主体按正式榜（满 10 场有效内战）优先、评分降序展示其余成员。

use crate::state::SummonerSnapshot;
use crate::theme::Palette;
use crate::ui::badge_pill;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    div, px, App, Div, FontWeight, InteractiveElement as _, IntoElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window,
};
use std::collections::HashSet;
use zhenxin_core::{PlayerProfile, MIN_RANKED_GAMES};

/// 渲染可调宽左侧花名册速切栏。
#[allow(clippy::too_many_arguments)]
pub fn render_roster_rail(
    width: f32,
    players: &[PlayerProfile],
    lcu_summoner: Option<&SummonerSnapshot>,
    selected_player_id: Option<&str>,
    highlight_selection: bool,
    search_keyword: &str,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    palette: Palette,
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

    let header = div()
        .px_3()
        .py(px(9.0))
        .flex()
        .items_center()
        .justify_between()
        .border_b_1()
        .border_color(palette.border)
        .text_size(px(11.5))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .child("花名册速切"),
        )
        .child(
            div()
                .text_color(palette.text_muted)
                .child(format!("{total_shown}人")),
        );

    let pinned_section = if let Some(sp) = self_player {
        let is_active = highlight_selection && selected_player_id == Some(sp.id.as_str());
        let is_ranked = sp.rating.games_count >= MIN_RANKED_GAMES;
        let pid = sp.id.clone();
        let sub_text = if is_ranked {
            format!("{}W {}L", sp.rating.wins, sp.rating.losses)
        } else {
            format!("定级 {}/{MIN_RANKED_GAMES}", sp.rating.games_count)
        };
        let score_text = if is_ranked {
            sp.rating.display_score.to_string()
        } else {
            "—".to_string()
        };
        Some(
            div()
                .flex_shrink_0()
                .px(px(6.0))
                .pt(px(6.0))
                .pb(px(6.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .id("rail-self-player")
                        .w_full()
                        .px_2()
                        .py(px(6.0))
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(if is_active {
                            palette.accent
                        } else {
                            palette.border_strong
                        })
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .cursor_pointer()
                        .bg(if is_active {
                            palette.accent_soft
                        } else {
                            palette.bg_elevated
                        })
                        .when(!is_active, |el| el.hover(|s| s.bg(palette.bg_hover)))
                        .on_click(move |_, window, cx| on_select_self(pid.clone(), window, cx))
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
                                        .child(div().flex_shrink_0().child(badge_pill(
                                            "本机",
                                            palette.accent_soft,
                                            palette.accent,
                                        )))
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(if is_active {
                                                    palette.accent
                                                } else {
                                                    palette.text_primary
                                                })
                                                .truncate()
                                                .child(sp.display_name.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .text_color(palette.text_muted)
                                        .truncate()
                                        .child(sub_text),
                                ),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if !is_ranked {
                                    palette.amber
                                } else if is_active {
                                    palette.accent
                                } else {
                                    palette.text_secondary
                                })
                                .child(score_text),
                        ),
                )
                .child(div().mx(px(2.0)).h(px(1.0)).bg(palette.border_strong)),
        )
    } else {
        lcu_summoner.filter(|s| !s.puuid.is_empty()).map(|me| {
            div()
                .flex_shrink_0()
                .px(px(6.0))
                .pt(px(6.0))
                .pb(px(6.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .px_2()
                        .py(px(6.0))
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(palette.border_strong)
                        .bg(palette.bg_elevated)
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .min_w_0()
                                .child(div().flex_shrink_0().child(badge_pill(
                                    "本机",
                                    palette.accent_soft,
                                    palette.accent,
                                )))
                                .child(
                                    div()
                                        .text_size(px(11.5))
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
                                .text_size(px(10.5))
                                .child(div().text_color(palette.text_muted).child("未入名单"))
                                .when(can_add_member, |el| {
                                    if enrolling_puuids.contains(me.puuid.as_str()) {
                                        el.child(badge_pill(
                                            "加入中...",
                                            palette.accent_soft,
                                            palette.accent,
                                        ))
                                    } else {
                                        el.child(
                                            div()
                                                .id("rail-enroll-self")
                                                .px(px(6.0))
                                                .py(px(1.0))
                                                .rounded(px(3.0))
                                                .bg(palette.accent_soft)
                                                .text_color(palette.accent)
                                                .font_weight(FontWeight::MEDIUM)
                                                .cursor_pointer()
                                                .hover(|s| s.bg(palette.bg_hover))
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
            .text_size(px(11.5))
            .text_color(palette.text_muted)
            .child(if players.is_empty() {
                "暂无名单成员"
            } else if self_player.is_some() && kw.is_empty() {
                "暂无其他成员"
            } else {
                "无匹配玩家"
            })
            .into_any_element()
    } else {
        div()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .p(px(6.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .children(sorted.into_iter().enumerate().map(|(idx, p)| {
                let is_active = highlight_selection && selected_player_id == Some(p.id.as_str());
                let is_ranked = p.rating.games_count >= MIN_RANKED_GAMES;
                let pid = p.id.clone();
                let cb = on_select_player.clone();
                let sub_text = if is_ranked {
                    format!("{}W {}L", p.rating.wins, p.rating.losses)
                } else {
                    format!("定级 {}/{MIN_RANKED_GAMES}", p.rating.games_count)
                };
                let score_text = if is_ranked {
                    p.rating.display_score.to_string()
                } else {
                    "—".to_string()
                };

                div()
                    .id(("rail-player", idx))
                    .w_full()
                    .px_2()
                    .py(px(6.0))
                    .rounded(px(4.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .cursor_pointer()
                    .bg(if is_active {
                        palette.accent_soft
                    } else {
                        palette.bg_chrome
                    })
                    .when(!is_active, |el| el.hover(|s| s.bg(palette.bg_hover)))
                    .on_click(move |_, window, cx| cb(pid.clone(), window, cx))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap(px(1.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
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
                                    .text_size(px(10.5))
                                    .text_color(palette.text_muted)
                                    .truncate()
                                    .child(sub_text),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if !is_ranked {
                                palette.amber
                            } else if is_active {
                                palette.accent
                            } else {
                                palette.text_secondary
                            })
                            .child(score_text),
                    )
            }))
            .into_any_element()
    };

    let footer = div()
        .px(px(10.0))
        .py_2()
        .border_t_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_between()
        .text_size(px(11.0))
        .child(div().text_color(palette.text_muted).child("满 10 场入榜"))
        .when(can_add_member, |el| {
            el.child(
                div()
                    .id("rail-quick-add")
                    .px(px(6.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .cursor_pointer()
                    .text_color(palette.accent)
                    .font_weight(FontWeight::MEDIUM)
                    .hover(|s| s.bg(palette.accent_soft))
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
