//! 战绩主视图：紧凑 Hero 档案（评分大字 + 4 格核心 KPI + 五维表现条 + 走势图）与高密度历史对局流。

use crate::state::{RecordViewState, SummonerSnapshot};
use crate::theme::Palette;
use crate::ui::{badge_pill, confidence_badge, format_duration, format_timestamp};
use crate::views::match_detail::{self, ParticipantAddCb};
use crate::views::{
    action_btn, asset_icon_slot, card, five_dim_bars, section_title, ActionCb, MatchKeyCb,
    OptI32Cb, OverrideCb, StrCb, UsizeCb,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    div, px, Div, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    RenderImage, StatefulInteractiveElement as _, Styled as _,
};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use zhenxin_core::{
    PlayerMatchSummary, PlayerProfile, PlayerRecordResponse, PlayerStats, RatingEntry,
    MIN_RANKED_GAMES,
};
use zhenxin_lcu::GameAssetCatalog;

/// 战绩视图交互回调集合。
pub struct RecordCallbacks {
    pub on_select_sample: UsizeCb,
    pub on_filter_champion: OptI32Cb,
    pub on_change_page: UsizeCb,
    pub on_select_match: MatchKeyCb,
    pub on_sync_self: ActionCb,
    pub on_add_self: ActionCb,
    pub on_close_detail: ActionCb,
    pub on_open_player: StrCb,
    pub on_add_participant: ParticipantAddCb,
    pub on_override_match: OverrideCb,
}

/// 渲染战绩页主体内容。
#[allow(clippy::too_many_arguments)]
pub fn render_record_view(
    state: &RecordViewState,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    roster_players: &[PlayerProfile],
    lcu_summoner: Option<&SummonerSnapshot>,
    is_admin: bool,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    palette: Palette,
    cb: RecordCallbacks,
) -> Div {
    let mut root = div().w_full().flex().flex_col().gap_3();

    if let Some(err) = &state.error {
        root = root.child(
            card(palette)
                .border_color(palette.red)
                .bg(palette.red_soft)
                .py_2()
                .text_size(px(12.0))
                .text_color(palette.red)
                .child(err.clone()),
        );
    }

    let Some(record) = &state.record else {
        let on_sync = cb.on_sync_self.clone();
        let unenrolled_self = if !state.loading_record && state.selected_player_id.is_none() {
            lcu_summoner.filter(|me| {
                !me.puuid.is_empty()
                    && !roster_players
                        .iter()
                        .any(|p| p.accounts.iter().any(|a| a.puuid == me.puuid))
            })
        } else {
            None
        };
        if let Some(me) = unenrolled_self {
            let on_add_self = cb.on_add_self.clone();
            let is_enrolling = enrolling_puuids.contains(me.puuid.as_str());
            return root.child(
                card(palette)
                    .py_10()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child("当前本机账号尚未加入内战名单"),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(palette.text_secondary)
                            .child(format!("已检测到本机账号：{}", me.full_name())),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(can_add_member, |el| {
                                if is_enrolling {
                                    el.child(badge_pill(
                                        "加入中...",
                                        palette.accent_soft,
                                        palette.accent,
                                    ))
                                } else {
                                    el.child(action_btn(
                                        "rec-enroll-self",
                                        "+ 将当前账号加入名单",
                                        palette.green_soft,
                                        palette.green,
                                        palette.bg_hover,
                                        palette.green,
                                        move |w, cx| on_add_self(w, cx),
                                    ))
                                }
                            })
                            .child(action_btn(
                                "rec-empty-sync",
                                "立即同步本人战绩",
                                palette.accent,
                                palette.accent_fg,
                                palette.accent_hover,
                                palette.accent,
                                move |w, cx| on_sync(w, cx),
                            )),
                    ),
            );
        }
        let empty_msg = if state.loading_record {
            "正在加载战绩数据..."
        } else {
            "暂无已选玩家战绩，请先在设置中连接服务端，或从左侧花名册速切栏点击任意玩家查看。"
        };
        return root.child(
            card(palette)
                .py_10()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(palette.text_secondary)
                        .child(empty_msg),
                )
                .child(action_btn(
                    "rec-empty-sync",
                    "立即同步本人战绩",
                    palette.accent,
                    palette.accent_fg,
                    palette.accent_hover,
                    palette.accent,
                    move |w, cx| on_sync(w, cx),
                )),
        );
    };

    root = root.child(render_hero_card(
        record,
        state.sample_limit,
        palette,
        cb.on_sync_self.clone(),
    ));
    if state.detail_target.is_some()
        || state.selected_match.is_some()
        || state.loading_detail
        || state.detail_error.is_some()
    {
        root = root.child(match_detail::render_match_detail_stage(
            state.selected_match.as_ref(),
            state.loading_detail,
            state.detail_error.as_deref(),
            state
                .detail_feedback
                .as_ref()
                .map(|(ok, s)| (*ok, s.as_str())),
            icon_cache,
            catalog,
            roster_players,
            is_admin,
            can_add_member,
            enrolling_puuids,
            palette,
            cb.on_close_detail,
            cb.on_open_player,
            cb.on_add_participant,
            cb.on_override_match,
        ));
    }
    root = root.child(render_match_list(
        state,
        record,
        icon_cache,
        catalog,
        palette,
        cb.on_select_sample,
        cb.on_filter_champion,
        cb.on_change_page,
        cb.on_select_match,
    ));
    root
}

fn render_hero_card(
    record: &PlayerRecordResponse,
    sample_limit: usize,
    palette: Palette,
    on_sync_self: ActionCb,
) -> Div {
    let p = &record.player;
    let ranked = p.rating.games_count >= MIN_RANKED_GAMES;
    let (conf_label, conf_color) = confidence_badge(p.rating.confidence, palette);
    let stats = pick_stats(record, sample_limit);
    let delta_color = if p.rating.last_delta > 0 {
        palette.green
    } else if p.rating.last_delta < 0 {
        palette.red
    } else {
        palette.text_muted
    };
    let delta_text = if p.rating.last_delta > 0 {
        format!("上局 +{}", p.rating.last_delta)
    } else if p.rating.last_delta < 0 {
        format!("上局 {}", p.rating.last_delta)
    } else {
        "暂无变动".to_string()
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

    let left_col = div()
        .flex_1()
        .min_w(px(280.0))
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap_3()
                .flex_wrap()
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .flex_wrap()
                                .child(
                                    div()
                                        .text_size(px(18.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(palette.text_primary)
                                        .child(p.display_name.clone()),
                                )
                                .child(badge_pill(conf_label, palette.bg_elevated, conf_color))
                                .when(!p.note.is_empty(), |el| {
                                    el.child(badge_pill(
                                        p.note.clone(),
                                        palette.bg_elevated,
                                        palette.text_secondary,
                                    ))
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(palette.text_muted)
                                .child(format!(
                                    "主 · {primary_acc} · μ {:.2} / σ {:.2}",
                                    p.rating.mu, p.rating.sigma
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .items_end()
                                .child(
                                    div()
                                        .text_size(px(if ranked { 28.0 } else { 17.0 }))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(if ranked {
                                            palette.accent
                                        } else {
                                            palette.amber
                                        })
                                        .child(if ranked {
                                            p.rating.display_score.to_string()
                                        } else {
                                            format!(
                                                "定级中 {}/{MIN_RANKED_GAMES}",
                                                p.rating.games_count
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(px(11.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(delta_color)
                                        .child(delta_text),
                                ),
                        )
                        .child(action_btn(
                            "rec-sync-btn",
                            "同步",
                            palette.accent,
                            palette.accent_fg,
                            palette.accent_hover,
                            palette.accent,
                            move |w, cx| on_sync_self(w, cx),
                        )),
                ),
        )
        .child(
            div()
                .grid()
                .grid_cols(4)
                .rounded(px(4.0))
                .border_1()
                .border_color(palette.border)
                .bg(palette.bg_elevated)
                .overflow_hidden()
                .child(hero_kpi_cell(
                    "场次",
                    stats.games_count.to_string(),
                    false,
                    palette,
                ))
                .child(hero_kpi_cell(
                    "胜率",
                    format!("{:.1}%", stats.win_rate * 100.0),
                    true,
                    palette,
                ))
                .child(hero_kpi_cell(
                    "总战绩",
                    format!("{}W {}L", p.rating.wins, p.rating.losses),
                    true,
                    palette,
                ))
                .child(hero_kpi_cell(
                    "KDA",
                    format!("{:.2}", stats.kda),
                    true,
                    palette,
                )),
        );

    let right_col = div()
        .flex_1()
        .min_w(px(280.0))
        .pl_3()
        .border_l_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .gap_3()
        .child(five_dim_bars(&stats, palette))
        .child(render_compact_trend(&record.entries, palette));

    card(palette)
        .flex()
        .items_center()
        .gap_4()
        .flex_wrap()
        .child(left_col)
        .child(right_col)
}

fn hero_kpi_cell(label: &'static str, value: String, left_border: bool, palette: Palette) -> Div {
    div()
        .px(px(10.0))
        .py(px(7.0))
        .when(left_border, |el| {
            el.border_l_1().border_color(palette.border)
        })
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px(10.5))
                .text_color(palette.text_muted)
                .child(label),
        )
        .child(
            div()
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .child(value),
        )
}

fn render_compact_trend(entries: &[RatingEntry], palette: Palette) -> Div {
    let mut points: Vec<&RatingEntry> = entries.iter().take(20).collect();
    points.reverse();

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .text_size(px(11.0))
        .child(
            div()
                .text_color(palette.text_muted)
                .font_weight(FontWeight::MEDIUM)
                .child("评分趋势（最近有效内战）"),
        )
        .when_some(points.last(), |el, last| {
            el.child(
                div()
                    .text_color(palette.accent)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{} 分", last.score_after)),
            )
        });

    if points.is_empty() {
        return div().flex().flex_col().gap_1().child(header).child(
            div()
                .h(px(52.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .child("暂无有效内战评分记录"),
        );
    }

    let min_s = points.iter().map(|e| e.score_after).min().unwrap_or(1500) - 16;
    let max_s = points.iter().map(|e| e.score_after).max().unwrap_or(1500) + 16;
    let span = (max_s - min_s).max(32) as f32;
    let chart_h = 62.0_f32;

    let bars = div()
        .h(px(chart_h))
        .px_1()
        .pt_1()
        .flex()
        .items_end()
        .gap(px(3.0))
        .border_b_1()
        .border_color(palette.border)
        .children(points.iter().map(|e| {
            let ratio = ((e.score_after - min_s) as f32 / span).clamp(0.10, 1.0);
            let h = (ratio * (chart_h - 8.0)).max(5.0);
            let c = if e.delta >= 0 {
                palette.green
            } else {
                palette.red
            };
            div()
                .flex_1()
                .min_w(px(4.0))
                .h(px(h))
                .rounded_t(px(2.0))
                .bg(c)
        }));

    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(header)
        .child(bars)
}

#[allow(clippy::too_many_arguments)]
fn render_match_list(
    state: &RecordViewState,
    record: &PlayerRecordResponse,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    palette: Palette,
    on_select_sample: UsizeCb,
    on_filter_champion: OptI32Cb,
    on_change_page: UsizeCb,
    on_select_match: MatchKeyCb,
) -> Div {
    let mut champs = BTreeSet::new();
    for m in &record.matches {
        champs.insert(m.my_participant.champion_id);
    }
    for e in &record.entries {
        champs.insert(e.champion_id);
    }

    let header = div()
        .px(px(14.0))
        .py_2()
        .border_b_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(section_title("历史对局流", palette))
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_muted)
                        .child("点击任意行在上方展开完整对局详情"),
                ),
        )
        .child(
            div().flex().items_center().gap_1().children(
                [
                    (20_usize, "近20"),
                    (50, "近50"),
                    (100, "近100"),
                    (0, "全部"),
                ]
                .into_iter()
                .map(|(limit, label)| {
                    let active = state.sample_limit == limit;
                    let on_pick = on_select_sample.clone();
                    div()
                        .id(("rec-win", limit))
                        .px(px(8.0))
                        .py(px(2.0))
                        .rounded(px(4.0))
                        .text_size(px(11.0))
                        .cursor_pointer()
                        .bg(if active {
                            palette.accent_soft
                        } else {
                            palette.bg_elevated
                        })
                        .text_color(if active {
                            palette.accent
                        } else {
                            palette.text_secondary
                        })
                        .border_1()
                        .border_color(if active {
                            palette.accent
                        } else {
                            palette.border
                        })
                        .on_click(move |_, w, cx| on_pick(limit, w, cx))
                        .child(label)
                }),
            ),
        );

    let on_filter_all = on_filter_champion.clone();
    let filter_bar = div()
        .px(px(14.0))
        .py(px(6.0))
        .border_b_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .flex()
        .items_center()
        .gap(px(5.0))
        .flex_wrap()
        .child(
            div()
                .id("rec-champ-all")
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(4.0))
                .text_size(px(11.0))
                .cursor_pointer()
                .bg(if state.champion_filter.is_none() {
                    palette.accent_soft
                } else {
                    palette.bg_card
                })
                .text_color(if state.champion_filter.is_none() {
                    palette.accent
                } else {
                    palette.text_secondary
                })
                .on_click(move |_, w, cx| on_filter_all(None, w, cx))
                .child("全部英雄"),
        )
        .children(champs.into_iter().take(12).map(|cid| {
            let active = state.champion_filter == Some(cid);
            let on_pick = on_filter_champion.clone();
            div()
                .id(("rec-champ", cid as usize))
                .px(px(6.0))
                .py(px(2.0))
                .rounded(px(4.0))
                .text_size(px(11.0))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(4.0))
                .bg(if active {
                    palette.accent_soft
                } else {
                    palette.bg_card
                })
                .text_color(if active {
                    palette.accent
                } else {
                    palette.text_secondary
                })
                .on_click(move |_, w, cx| on_pick(Some(cid), w, cx))
                .child(asset_icon_slot(
                    icon_cache.get(&format!("champ:{cid}")),
                    16.0,
                    3.0,
                    "",
                    palette,
                ))
                .child(catalog.champion_name(cid))
        }));

    let selected_key = state
        .detail_target
        .as_ref()
        .map(|(p, g)| (p.as_str(), *g))
        .or_else(|| {
            state
                .selected_match
                .as_ref()
                .map(|d| (d.match_data.platform_id.as_str(), d.match_data.game_id))
        });

    let rows = if record.matches.is_empty() {
        div()
            .py_6()
            .flex()
            .justify_center()
            .text_size(px(12.0))
            .text_color(palette.text_muted)
            .child("当前筛选条件下暂无对局")
    } else {
        div()
            .flex()
            .flex_col()
            .children(record.matches.iter().enumerate().map(|(i, m)| {
                let is_sel = selected_key == Some((m.platform_id.as_str(), m.game_id));
                render_match_row(
                    i,
                    m,
                    is_sel,
                    icon_cache,
                    catalog,
                    palette,
                    on_select_match.clone(),
                )
            }))
    };

    let total_pages = record
        .total_matches
        .max(1)
        .div_ceil(record.page_size.max(1));
    let prev_page = state.page.saturating_sub(1).max(1);
    let next_page = (state.page + 1).min(total_pages);
    let on_prev = on_change_page.clone();
    let on_next = on_change_page;

    let pager = div()
        .px(px(14.0))
        .py_2()
        .border_t_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .child(format!(
                    "共 {} 场 · 第 {} / {} 页",
                    record.total_matches, state.page, total_pages
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(action_btn(
                    "rec-prev-page",
                    "上一页",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    move |w, cx| on_prev(prev_page, w, cx),
                ))
                .child(action_btn(
                    "rec-next-page",
                    "下一页",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    move |w, cx| on_next(next_page, w, cx),
                )),
        );

    card(palette)
        .p_0()
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(header)
        .child(filter_bar)
        .child(rows)
        .child(pager)
}

fn render_match_row(
    idx: usize,
    m: &PlayerMatchSummary,
    is_selected: bool,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    palette: Palette,
    on_select: MatchKeyCb,
) -> impl IntoElement {
    let p = &m.my_participant;
    let win_fg = if p.win { palette.green } else { palette.red };
    let (delta_text, delta_color) = match m.delta {
        Some(d) if d > 0 => (format!("+{d}"), palette.green),
        Some(d) if d < 0 => (format!("{d}"), palette.red),
        Some(_) => ("0".to_string(), palette.text_muted),
        None => ("—".to_string(), palette.text_muted),
    };
    let kda_ratio =
        (i64::from(p.kills) + i64::from(p.assists)) as f64 / i64::from(p.deaths).max(1) as f64;
    let plat = m.platform_id.clone();
    let gid = m.game_id;

    div()
        .id(("rec-match-row", idx))
        .relative()
        .pl(px(14.0))
        .pr(px(14.0))
        .py(px(8.0))
        .when(idx > 0, |el| el.border_t_1().border_color(palette.border))
        .bg(if is_selected {
            palette.accent_soft
        } else {
            palette.bg_card
        })
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .cursor_pointer()
        .when(!is_selected, |el| el.hover(|s| s.bg(palette.bg_hover)))
        .on_click(move |_, w, cx| on_select(plat.clone(), gid, w, cx))
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .bottom_0()
                .w(px(3.0))
                .bg(win_fg),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .min_w_0()
                .child(
                    div()
                        .w(px(28.0))
                        .flex_shrink_0()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(win_fg)
                        .child(if p.win { "胜利" } else { "失败" }),
                )
                .child(asset_icon_slot(
                    icon_cache.get(&format!("champ:{}", p.champion_id)),
                    30.0,
                    4.0,
                    p.champion_id.to_string(),
                    palette,
                ))
                .child(
                    div()
                        .min_w_0()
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
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.text_primary)
                                        .child(catalog.champion_name(p.champion_id)),
                                )
                                .child(badge_pill(
                                    if m.is_valid_custom {
                                        format!("有效内战 · {}人", m.matched_roster_count)
                                    } else {
                                        format!("未计入 · {}人", m.matched_roster_count)
                                    },
                                    if m.is_valid_custom {
                                        palette.bg_elevated
                                    } else {
                                        palette.amber_soft
                                    },
                                    if m.is_valid_custom {
                                        palette.text_secondary
                                    } else {
                                        palette.amber
                                    },
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(palette.text_muted)
                                .child(format!(
                                    "{} · {} · {} · 伤害 {}",
                                    format_timestamp(m.game_creation_ms),
                                    format_duration(m.game_duration),
                                    m.platform_id,
                                    format_k(p.total_damage_to_champions)
                                )),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_4()
                .flex_shrink_0()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .child(
                            div()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child(format!("{}/{}/{}", p.kills, p.deaths, p.assists)),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(palette.text_muted)
                                .child(format!("KDA {:.2}", kda_ratio)),
                        ),
                )
                .child(
                    div()
                        .w(px(36.0))
                        .flex()
                        .justify_end()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::BOLD)
                        .text_color(delta_color)
                        .child(delta_text),
                ),
        )
}

fn format_k(val: i32) -> String {
    if val >= 1000 {
        format!("{:.1}k", val as f64 / 1000.0)
    } else {
        val.to_string()
    }
}

fn pick_stats(record: &PlayerRecordResponse, limit: usize) -> PlayerStats {
    record
        .samples
        .iter()
        .find(|s| s.limit == limit)
        .map(|s| s.stats.clone())
        .unwrap_or_else(|| record.player.stats.clone())
}
