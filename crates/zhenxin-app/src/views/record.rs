//! 战绩主视图：服务端能力档案、单局贡献与能力趋势、历史战绩列表。

use crate::state::{RatingWork, RecordViewState, RosterState, SummonerSnapshot};
use crate::theme::{DensityMetrics, Palette};
use crate::ui::{
    badge_pill_sized, confidence_badge, format_duration, format_timestamp, rating_work_badge,
};
use crate::views::honors;
use crate::views::match_detail::{
    captured_stat, contribution_text, contribution_value, kda_text, status_badge, V3_MEDAL_NOTE,
};
use crate::views::roster::{
    delta_display, last_rated_delta, placement_text, streak_text, win_rate_text,
};
use crate::views::{
    action_btn, asset_icon_slot, card, five_dim_bars, kda_average_text, percent_text, sample_value,
    section_title, ActionCb, BoolCb, MatchKeyCb, OptI32Cb, UsizeCb,
};
use gpui::component::button::Button;
use gpui::component::chart::LineChart;
use gpui::component::popover::Popover;
use gpui::component::scroll::ScrollableElement as _;
use gpui::component::tooltip::Tooltip;
use gpui::component::{IconName, Selectable as _, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, px, Anchor, Div, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    RenderImage, StatefulInteractiveElement as _, Styled as _,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use zhenxin_core::{
    is_v3, AutoRecalculation, ChampionCount, PlayerMatchSummary, PlayerRating,
    PlayerRecordResponse, PlayerStats, RatingEntry, RatingStatus,
};
use zhenxin_lcu::GameAssetCatalog;

const TOP_CHAMPION_FILTERS: usize = 5;

/// 战绩视图交互回调集合。
pub struct RecordCallbacks {
    pub on_select_sample: UsizeCb,
    pub on_toggle_rated_only: BoolCb,
    pub on_filter_champion: OptI32Cb,
    pub on_change_page: UsizeCb,
    pub on_select_match: MatchKeyCb,
    pub on_sync_self: ActionCb,
    pub on_add_self: ActionCb,
}

/// 渲染战绩页主体内容。
#[allow(clippy::too_many_arguments)]
pub fn render_record_view(
    state: &RecordViewState,
    season_picker: Option<Div>,
    insights: &crate::insights::Insights,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    roster: &RosterState,
    lcu_summoner: Option<&SummonerSnapshot>,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    palette: Palette,
    density: DensityMetrics,
    cb: RecordCallbacks,
) -> Div {
    let mut root = div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(density.gap))
        .children(season_picker);
    let badge_fs = (density.fs_xs - 0.5).max(10.0);

    if let Some(err) = &state.error {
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

    let Some(record) = &state.record else {
        let on_sync = cb.on_sync_self.clone();
        let unenrolled_self = if !state.loading_record && state.selected_player_id.is_none() {
            lcu_summoner.filter(|me| {
                !me.puuid.is_empty()
                    && !roster
                        .players
                        .iter()
                        .any(|p| p.accounts.iter().any(|a| a.puuid == me.puuid))
            })
        } else {
            None
        };
        if let Some(me) = unenrolled_self {
            let on_add_self = cb.on_add_self.clone();
            let is_enrolling = enrolling_puuids.contains(me.puuid.as_str());
            let work = roster.enrollment_status(me.puuid.as_str());
            return root.child(
                card(palette, density)
                    .py_10()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(density.gap))
                    .child(
                        div()
                            .text_size(px(density.fs_title))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child("当前本机账号尚未加入内战名单"),
                    )
                    .child(
                        div()
                            .text_size(px(density.fs_base))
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
                                    el.child(badge_pill_sized(
                                        "加入中...",
                                        palette.accent_soft,
                                        palette.accent,
                                        badge_fs,
                                    ))
                                } else if let Some(work) = work {
                                    el.child(rating_work_badge(work, palette, badge_fs))
                                } else {
                                    el.child(action_btn(
                                        "rec-enroll-self",
                                        "+ 将当前账号加入名单",
                                        palette.green_soft,
                                        palette.green,
                                        palette.bg_hover,
                                        palette.green,
                                        density,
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
                                density,
                                move |w, cx| on_sync(w, cx),
                            )),
                    ),
            );
        }
        let empty_msg = if state.loading_record {
            "正在加载战绩数据..."
        } else {
            "暂无已选玩家战绩，请先在设置中连接服务端，或从左侧服务器玩家列表点击任意玩家查看。"
        };
        return root.child(
            card(palette, density)
                .py_10()
                .flex()
                .flex_col()
                .items_center()
                .gap(px(density.gap))
                .child(
                    div()
                        .text_size(px(density.fs_base))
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
                    density,
                    move |w, cx| on_sync(w, cx),
                )),
        );
    };

    let preseason = record.season_id == Some(crate::seasons::PRESEASON);
    root = if preseason {
        root.child(
            card(palette, density)
                .child(section_title(
                    record.player.display_name.clone(),
                    palette,
                    density,
                ))
                .child(
                    div()
                        .text_color(palette.text_muted)
                        .text_size(px(density.fs_sm))
                        .child("预赛季 · 仅供复盘，不显示正式能力与赛季统计"),
                ),
        )
    } else {
        root.child(render_hero_card(
            record,
            state.sample_limit,
            state.champion_filter,
            state.rated_only,
            icon_cache,
            catalog,
            palette,
            density,
            cb.on_sync_self.clone(),
            cb.on_filter_champion.clone(),
        ))
    };
    let matchup_load = match state.season_id {
        None => Some(&insights.matchups),
        id if id == insights.matchup_season_id => Some(&insights.historical_matchups),
        _ => None,
    };
    if let (Some(me), Some(matchup_load)) = (
        lcu_summoner
            .filter(|me| !preseason && !record.player.accounts.iter().any(|a| a.puuid == me.puuid)),
        matchup_load,
    ) {
        let matchup = matchup_load.data.as_ref().filter(|data| {
            data.season_id == record.season_id
                && data.run_id == record.run_id
                && data.rule_version == record.rule_version
                && data.roster_revision == record.roster_revision
        });
        let mut line = card(palette, density)
            .py_2()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .text_size(px(density.fs_sm))
            .text_color(palette.text_secondary)
            .child(format!("敌友胜率 · 我的账号：{}", me.full_name()));
        line = if let Some(peer) = matchup.and_then(|data| {
            data.players
                .iter()
                .find(|peer| peer.player_id.as_deref() == Some(record.player.id.as_str()))
        }) {
            line.child(super::insights::matchup_line(peer, palette, density))
        } else if matchup.is_some() {
            line.child("暂无共同计分局")
        } else if let Some(error) = &matchup_load.error {
            line.child(error.message.clone())
        } else if matchup_load.loading {
            line.child("正在加载…")
        } else {
            line.child("暂无数据")
        };
        root = root.child(line);
    }
    root = root.child(render_match_list(
        state,
        record,
        roster.rating_task(),
        icon_cache,
        catalog,
        palette,
        density,
        cb.on_select_sample,
        cb.on_toggle_rated_only,
        cb.on_filter_champion,
        cb.on_change_page,
        cb.on_select_match,
    ));
    root
}

#[allow(clippy::too_many_arguments)]
fn render_hero_card(
    record: &PlayerRecordResponse,
    sample_limit: usize,
    champion_filter: Option<i32>,
    rated_only: bool,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    palette: Palette,
    density: DensityMetrics,
    on_sync_self: ActionCb,
    on_filter_champion: OptI32Cb,
) -> Div {
    let p = &record.player;
    let rating = &p.rating;
    let v3 = is_v3(&record.rule_version);
    let (conf_label, conf_color) = confidence_badge(p.rating.confidence, palette);
    let stats = pick_stats(record, sample_limit);
    let champ_counts = collect_champion_counts(record);
    let top_three = &champ_counts[..champ_counts.len().min(3)];
    let badge_fs = (density.fs_xs - 0.5).max(10.0);
    let (delta_text, delta_color) = delta_display(last_rated_delta(rating), palette);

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

    let sample_text = |format: fn(&PlayerStats) -> String| {
        stats
            .filter(|s| s.games_count > 0)
            .map_or_else(|| "—".into(), format)
    };
    let [conversion_text, cs_text, gold_text] = economy_stat_texts(stats);

    let kpi_block = div()
        .rounded(px(density.radius))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(
            div()
                .grid()
                .grid_cols(4)
                .child(hero_kpi_cell(
                    "计分场次",
                    stats.map_or_else(|| "—".into(), |s| s.games_count.to_string()),
                    false,
                    palette,
                    density,
                ))
                .child(hero_kpi_cell(
                    "胜率",
                    sample_text(|s| win_rate_text(s, 1)),
                    true,
                    palette,
                    density,
                ))
                .child(hero_kpi_cell(
                    "战绩",
                    sample_text(|s| format!("{}胜 {}负", s.wins, s.losses)),
                    true,
                    palette,
                    density,
                ))
                .child(hero_kpi_cell(
                    "KDA",
                    stats.map_or_else(|| "—".into(), kda_average_text),
                    true,
                    palette,
                    density,
                )),
        )
        .child(
            div()
                .border_t_1()
                .border_color(palette.border)
                .grid()
                .grid_cols(3)
                .child(hero_kpi_cell(
                    "伤害转化率",
                    conversion_text,
                    false,
                    palette,
                    density,
                ))
                .child(hero_kpi_cell("补刀比", cs_text, true, palette, density))
                .child(hero_kpi_cell("经济比", gold_text, true, palette, density)),
        );

    let top_champ_icon_sz = if density.is_compact { 22.0 } else { 26.0 };
    let champ_profile_bar = div()
        .px(px(if density.is_compact { 9.0 } else { 12.0 }))
        .py(px(if density.is_compact { 7.0 } else { 9.0 }))
        .rounded(px(density.radius))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .flex()
        .flex_col()
        .gap(px(if density.is_compact { 6.0 } else { 8.0 }))
        .child(
            div()
                .text_size(px((density.fs_xs - 0.5).max(10.5)))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_muted)
                .child(if rated_only {
                    "常玩英雄 · 计分自定义"
                } else {
                    "常玩英雄 · 收录对局"
                }),
        )
        .child(if top_three.is_empty() {
            div()
                .text_size(px(density.fs_xs))
                .text_color(palette.text_muted)
                .child("暂无常玩英雄记录")
        } else {
            div()
                .grid()
                .grid_cols(3)
                .gap(px(if density.is_compact { 6.0 } else { 8.0 }))
                .children(top_three.iter().map(|entry| {
                    let cid = entry.champion_id;
                    let active = champion_filter == Some(cid);
                    let on_pick = on_filter_champion.clone();
                    div()
                        .id(("rec-hero-top-champ", cid as usize))
                        .px(px(if density.is_compact { 6.0 } else { 8.0 }))
                        .py(px(if density.is_compact { 4.0 } else { 6.0 }))
                        .rounded(px(density.radius))
                        .border_1()
                        .border_color(if active {
                            palette.accent
                        } else {
                            palette.border
                        })
                        .bg(if active {
                            palette.accent_soft
                        } else {
                            palette.bg_card
                        })
                        .cursor_pointer()
                        .hover(|s| s.bg(palette.bg_hover))
                        .on_click(move |_, w, cx| {
                            let next = if active { None } else { Some(cid) };
                            on_pick(next, w, cx);
                        })
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .min_w_0()
                        .child(asset_icon_slot(
                            icon_cache.get(&format!("champ:{cid}")),
                            top_champ_icon_sz,
                            4.0,
                            cid.to_string(),
                            palette,
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(density.fs_xs))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if active {
                                            palette.accent
                                        } else {
                                            palette.text_primary
                                        })
                                        .child(catalog.champion_name(cid)),
                                )
                                .child(
                                    div()
                                        .text_size(px((density.fs_xs - 1.5).max(9.5)))
                                        .text_color(if active {
                                            palette.accent
                                        } else {
                                            palette.text_muted
                                        })
                                        .child(format!("{} 场", entry.count)),
                                ),
                        )
                }))
        });

    let left_col = div()
        .flex_1()
        .min_w(px(300.0))
        .flex()
        .flex_col()
        .gap(px(density.gap))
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
                                        .text_size(px(density.fs_title + 3.0))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(palette.text_primary)
                                        .child(p.display_name.clone()),
                                )
                                .child(badge_pill_sized(
                                    rating.rank.map_or_else(
                                        || {
                                            format!(
                                                "{conf_label} {}",
                                                placement_text(rating.games_count)
                                            )
                                        },
                                        |rank| format!("{conf_label} · 第 {rank} 名"),
                                    ),
                                    palette.bg_elevated,
                                    conf_color,
                                    badge_fs,
                                ))
                                .when(!p.note.is_empty(), |el| {
                                    el.child(badge_pill_sized(
                                        p.note.clone(),
                                        palette.bg_elevated,
                                        palette.text_secondary,
                                        badge_fs,
                                    ))
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(density.fs_xs))
                                .text_color(palette.text_muted)
                                .child(format!(
                                    "主 · {primary_acc} · μ {:.2} / σ {:.2}",
                                    rating.mu, rating.sigma
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(density.fs_xs))
                                .text_color(palette.text_muted)
                                .child(format!(
                                    "历史可信度 {:.0}% · {} 种对手阵容",
                                    rating.history_confidence * 100.0,
                                    rating.distinct_opponents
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
                                        .text_size(px(density.fs_hero))
                                        .font_weight(FontWeight::BOLD)
                                        .text_color(if rating.rank.is_some() {
                                            palette.accent
                                        } else {
                                            palette.amber
                                        })
                                        .child(rating.display_score.to_string()),
                                )
                                .child(
                                    div()
                                        .text_size(px(density.fs_xs))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(delta_color)
                                        .child(format!("能力分 · 上次计分 {delta_text}")),
                                ),
                        )
                        .child(action_btn(
                            "rec-sync-btn",
                            "同步",
                            palette.accent,
                            palette.accent_fg,
                            palette.accent_hover,
                            palette.accent,
                            density,
                            move |w, cx| on_sync_self(w, cx),
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .text_size(px(density.fs_xs))
                .text_color(palette.text_secondary)
                .child(format!(
                    "累计计分 {} 场 · 平均贡献 {} · MVP {} / SVP {}",
                    rating.games_count,
                    contribution_text(rating.average_contribution, v3),
                    rating.mvp_count,
                    rating.svp_count
                ))
                .child(rating_summary(rating, v3))
                .when_some(super::seasons::season_rating_text(rating), |el, text| {
                    el.child(text)
                })
                .when(v3, |el| {
                    el.child(div().text_color(palette.text_muted).child(V3_MEDAL_NOTE))
                })
                .when(!record.run_id.is_empty(), |el| {
                    el.child(
                        div()
                            .truncate()
                            .text_color(palette.text_muted)
                            .child(format!(
                                "评分批次 {} · {}",
                                record.run_id, record.rule_version
                            )),
                    )
                }),
        )
        .child(kpi_block)
        .child(champ_profile_bar);

    let right_col = div()
        .flex_1()
        .min_w(px(280.0))
        .pl_3()
        .border_l_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .gap(px(density.gap))
        .when_some(stats, |el, stats| {
            el.child(five_dim_bars(stats, palette, density))
        })
        .when(stats.is_none(), |el| {
            el.child(
                div()
                    .text_size(px(density.fs_xs))
                    .text_color(palette.text_muted)
                    .child("服务端未提供所选统计样本"),
            )
        })
        .child(render_compact_trend(
            &record.entries,
            sample_limit,
            rating.season_start_score,
            v3,
            palette,
            density,
        ));

    card(palette, density)
        .flex()
        .items_center()
        .gap_4()
        .flex_wrap()
        .child(left_col)
        .child(right_col)
}

fn hero_kpi_cell(
    label: &'static str,
    value: String,
    left_border: bool,
    palette: Palette,
    density: DensityMetrics,
) -> Div {
    div()
        .px(px(if density.is_compact { 9.0 } else { 12.0 }))
        .py(px(if density.is_compact { 6.0 } else { 9.0 }))
        .when(left_border, |el| {
            el.border_l_1().border_color(palette.border)
        })
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_size(px((density.fs_xs - 0.5).max(10.5)))
                .text_color(palette.text_muted)
                .child(label),
        )
        .child(
            div()
                .text_size(px(density.fs_base))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .child(value),
        )
}

fn rating_summary(rating: &PlayerRating, v3: bool) -> String {
    if v3 {
        format!("{}（不计入能力）", streak_text(rating))
    } else {
        format!(
            "表现超预期 {} 场 · 败方加分 {} 场 · 胜方扣分 {} 场",
            rating.above_expected, rating.losses_with_gain, rating.wins_with_loss
        )
    }
}

#[cfg(test)]
#[test]
fn record_summary_keeps_v3_streak_points_independent_and_preserves_v2() {
    let rating = PlayerRating {
        current_streak: 0,
        best_streak: 7,
        streak_points: 18,
        above_expected: 4,
        wins_with_loss: 1,
        losses_with_gain: 2,
        ..Default::default()
    };
    assert_eq!(
        rating_summary(&rating, true),
        "当前连胜 0 场 · 最高 7 场 · 累计连胜奖励 18 分（不计入能力）"
    );
    assert_eq!(
        rating_summary(&rating, false),
        "表现超预期 4 场 · 败方加分 2 场 · 胜方扣分 1 场"
    );
}

fn economy_stat_texts(stats: Option<&PlayerStats>) -> [String; 3] {
    let conversion =
        stats.and_then(|s| sample_value(s, |c| c.conversion, s.damage_conversion_rate));
    let cs = stats.and_then(|s| sample_value(s, |c| c.cs, s.avg_cs_share));
    let gold = stats.and_then(|s| sample_value(s, |c| c.gold, s.avg_gold_share));
    [
        percent_text(conversion, 0),
        percent_text(cs, 1),
        percent_text(gold, 1),
    ]
}

// entries 为服务端按时间倒序返回的计分明细。先选窗口，再丢弃无贡献分的场次，
// 避免为补齐样本引入窗口之前的对局，也不把缺失记成零分。
fn trend_window(entries: &[RatingEntry], limit: usize) -> &[RatingEntry] {
    if limit == 0 {
        entries
    } else {
        &entries[..limit.min(entries.len())]
    }
}

fn render_compact_trend(
    entries: &[RatingEntry],
    sample_limit: usize,
    season_start_score: Option<i32>,
    v3: bool,
    palette: Palette,
    density: DensityMetrics,
) -> Div {
    let total_entries = entries.len();
    let entries = trend_window(entries, sample_limit);
    let mut charts = div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .text_size(px(density.fs_xs))
        .text_color(palette.text_muted);
    if entries.is_empty() {
        return charts.child(season_start_score.map_or_else(
            || "暂无计分对局，无法显示能力与贡献趋势".into(),
            |score| format!("赛季起始 {score} · 暂无计分对局"),
        ));
    }
    let chart_h = if density.is_compact { 54.0 } else { 66.0 };
    for personal in [false, true] {
        let mut points: Vec<_> = entries
            .iter()
            .rev()
            .filter_map(|e| {
                let value = if personal {
                    e.contribution_score?
                } else {
                    f64::from(e.score_after)
                };
                Some((
                    e.game_creation_ms,
                    value,
                    e.delta,
                    e.platform_id.clone(),
                    e.game_id,
                ))
            })
            .collect();
        let Some(last) = points.last() else {
            charts = charts.child("本窗口暂无个人贡献分");
            continue;
        };
        let last_value = last.1;
        if let Some(start) =
            season_start_score.filter(|_| !personal && entries.len() == total_entries)
        {
            points.insert(0, (0, f64::from(start), 0, String::new(), 0));
        }
        let (id, title, color, domain, label) = if personal {
            (
                "rec-contribution",
                "单局贡献",
                palette.amber,
                (1.0, 10.0),
                format!(
                    "有分 {} / {} 场 · 最近有分 {}",
                    points.len(),
                    entries.len(),
                    contribution_value(last_value, v3)
                ),
            )
        } else {
            let (lo, hi) = points.iter().fold((last_value, last_value), |(lo, hi), p| {
                (lo.min(p.1), hi.max(p.1))
            });
            (
                "rec-ability",
                "赛后能力",
                palette.blue,
                (lo - 8.0, hi + 8.0),
                format!("{} 场 · 最近 {:.0} 分", entries.len(), last_value),
            )
        };
        let dots = points.len() <= 12;
        let line = LineChart::new(points)
            .id(id)
            .name(title)
            .accessibility_label(title)
            .x(|p| format!("{}:{}", p.3, p.4))
            .y(|p| p.1)
            .y_domain(domain.0, domain.1)
            .y_padding(6.0, 6.0)
            .x_axis(false)
            .y_axis(true)
            .y_tick_count(2)
            .y_tick_format(|v| format!("{v:.0}"))
            .linear()
            .stroke(color)
            .appear(false)
            .tooltip_title(|p| {
                if p.3.is_empty() {
                    "赛季起始".into()
                } else {
                    format!("{} · {} #{}", format_timestamp(p.0), p.3, p.4).into()
                }
            })
            .tooltip_value(move |p, value| {
                if personal && v3 {
                    format!("{value:.3}").into()
                } else if personal {
                    contribution_value(value, v3).into()
                } else {
                    format!("{value:.0} ({:+})", p.2).into()
                }
            });
        charts = charts
            .child(
                div().flex().justify_between().child(title).child(
                    div()
                        .text_color(color)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(chart_h))
                    .child(if dots { line.dot() } else { line }),
            );
    }
    charts
}

fn collect_champion_counts(record: &PlayerRecordResponse) -> Vec<&ChampionCount> {
    record
        .champion_counts
        .iter()
        .filter(|c| c.champion_id > 0 && c.count > 0)
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn render_match_list(
    state: &RecordViewState,
    record: &PlayerRecordResponse,
    task: Option<&AutoRecalculation>,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    palette: Palette,
    density: DensityMetrics,
    on_select_sample: UsizeCb,
    on_toggle_rated_only: BoolCb,
    on_filter_champion: OptI32Cb,
    on_change_page: UsizeCb,
    on_select_match: MatchKeyCb,
) -> Div {
    let champ_counts = collect_champion_counts(record);
    let top_champs = &champ_counts[..champ_counts.len().min(TOP_CHAMPION_FILTERS)];
    let overflow_champs = if champ_counts.len() > TOP_CHAMPION_FILTERS {
        &champ_counts[TOP_CHAMPION_FILTERS..]
    } else {
        &[]
    };

    let preseason = record.season_id == Some(crate::seasons::PRESEASON);
    let rated_only = state.rated_only && !preseason;
    let toggle_label = if rated_only {
        "✓ 只看自定义"
    } else {
        "只看自定义"
    };
    let header = div()
        .px(px(density.pad_card))
        .py(px(if density.is_compact { 8.0 } else { 11.0 }))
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
                .flex_wrap()
                .child(section_title("历史战绩", palette, density))
                .when(!preseason, |el| {
                    el.child(
                        div()
                            .id("rec-rated-only-toggle")
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(density.radius))
                            .text_size(px(density.fs_xs))
                            .font_weight(if rated_only {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .cursor_pointer()
                            .border_1()
                            .border_color(if rated_only {
                                palette.accent
                            } else {
                                palette.border
                            })
                            .bg(if rated_only {
                                palette.accent_soft
                            } else {
                                palette.bg_elevated
                            })
                            .text_color(if rated_only {
                                palette.accent
                            } else {
                                palette.text_secondary
                            })
                            .hover(|s| s.bg(palette.bg_hover))
                            .tooltip(|w, cx| {
                                Tooltip::new(
                                    "过滤未计分与待审核对局，仅显示已计入能力分的自定义内战",
                                )
                                .build(w, cx)
                            })
                            .on_click(move |_, w, cx| on_toggle_rated_only(!rated_only, w, cx))
                            .child(toggle_label),
                    )
                }),
        )
        .when(!preseason, |el| {
            el.child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child("计分统计与趋势")
                    .children(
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
                                .py(px(3.0))
                                .rounded(px(density.radius))
                                .text_size(px(density.fs_xs))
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
            )
        });

    let on_filter_all = on_filter_champion.clone();
    let active_overflow = state.champion_filter.and_then(|cid| {
        overflow_champs
            .iter()
            .find(|item| item.champion_id == cid)
            .cloned()
    });
    let overflow_popover = if !overflow_champs.is_empty() {
        let trigger_label = if let Some(sel) = &active_overflow {
            format!("{} ({})", catalog.champion_name(sel.champion_id), sel.count)
        } else {
            format!("更多英雄 ({})", overflow_champs.len())
        };
        let trigger_btn = Button::new("rec-champ-more-btn")
            .xsmall()
            .compact()
            .outline()
            .selected(active_overflow.is_some())
            .label(trigger_label)
            .icon(IconName::ChevronDown);
        let overflow_items: Vec<(i32, usize, String, Option<Arc<RenderImage>>)> = overflow_champs
            .iter()
            .map(|c| {
                (
                    c.champion_id,
                    c.count,
                    catalog.champion_name(c.champion_id),
                    icon_cache.get(&format!("champ:{}", c.champion_id)).cloned(),
                )
            })
            .collect();
        let current_filter = state.champion_filter;
        let on_pick_more = on_filter_champion.clone();
        Some(
            Popover::new("rec-champ-more-popover")
                .anchor(Anchor::TopLeft)
                .trigger(trigger_btn)
                .p_2()
                .content(move |_state, _window, cx| {
                    let pop_entity = cx.entity();
                    div()
                        .w(px(236.0))
                        .max_h(px(280.0))
                        .overflow_y_scrollbar()
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .children(overflow_items.iter().map(|(cid, cnt, name, icon)| {
                            let cid = *cid;
                            let cnt = *cnt;
                            let active = current_filter == Some(cid);
                            let on_pick = on_pick_more.clone();
                            let pop = pop_entity.clone();
                            div()
                                .id(("rec-champ-pop", cid as usize))
                                .px(px(8.0))
                                .py(px(5.0))
                                .rounded(px(density.radius))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .bg(if active {
                                    palette.accent_soft
                                } else {
                                    palette.bg_card
                                })
                                .hover(|s| s.bg(palette.bg_hover))
                                .on_click(move |_, w, cx| {
                                    pop.update(cx, |s, cx| s.dismiss(w, cx));
                                    on_pick(Some(cid), w, cx);
                                })
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .min_w_0()
                                        .child(asset_icon_slot(
                                            icon.as_ref(),
                                            18.0,
                                            3.0,
                                            "",
                                            palette,
                                        ))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(density.fs_xs))
                                                .font_weight(if active {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .text_color(if active {
                                                    palette.accent
                                                } else {
                                                    palette.text_primary
                                                })
                                                .child(name.clone()),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(px((density.fs_xs - 1.0).max(10.0)))
                                        .text_color(if active {
                                            palette.accent
                                        } else {
                                            palette.text_muted
                                        })
                                        .child(format!("{cnt} 场")),
                                )
                        }))
                }),
        )
    } else {
        None
    };

    let filter_bar = div()
        .px(px(density.pad_card))
        .py(px(if density.is_compact { 6.0 } else { 8.0 }))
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
                .px(px(8.0))
                .py(px(3.0))
                .rounded(px(density.radius))
                .text_size(px(density.fs_xs))
                .cursor_pointer()
                .border_1()
                .border_color(if state.champion_filter.is_none() {
                    palette.accent
                } else {
                    palette.border
                })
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
        .children(top_champs.iter().map(|entry| {
            let cid = entry.champion_id;
            let active = state.champion_filter == Some(cid);
            let on_pick = on_filter_champion.clone();
            div()
                .id(("rec-champ", cid as usize))
                .px(px(7.0))
                .py(px(3.0))
                .rounded(px(density.radius))
                .text_size(px(density.fs_xs))
                .cursor_pointer()
                .border_1()
                .border_color(if active {
                    palette.accent
                } else {
                    palette.border
                })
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
                .child(
                    div()
                        .text_size(px((density.fs_xs - 1.5).max(9.5)))
                        .text_color(if active {
                            palette.accent
                        } else {
                            palette.text_muted
                        })
                        .child(entry.count.to_string()),
                )
        }))
        .when_some(overflow_popover, |el, pop| el.child(pop));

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

    let v3 = is_v3(&record.rule_version);
    let rows = if record.matches.is_empty() {
        let empty_tip = if state.rated_only && state.champion_filter.is_none() {
            "暂无已计入的自定义对局，可关闭「只看自定义」查看全部收录对局"
        } else {
            "当前筛选条件下暂无对局"
        };
        div()
            .py_6()
            .flex()
            .justify_center()
            .text_size(px(density.fs_sm))
            .text_color(palette.text_muted)
            .child(empty_tip)
    } else {
        div()
            .flex()
            .flex_col()
            .children(record.matches.iter().enumerate().map(|(i, m)| {
                let is_sel = selected_key == Some((m.platform_id.as_str(), m.game_id));
                render_match_row(
                    i,
                    m,
                    task,
                    v3,
                    is_sel,
                    icon_cache,
                    catalog,
                    palette,
                    density,
                    on_select_match.clone(),
                )
            }))
    };

    let total_pages = record
        .total_matches
        .max(1)
        .div_ceil(record.page_size.max(1));
    let record_page = record.page;
    let prev_page = record_page.saturating_sub(1).max(1);
    let next_page = record_page.saturating_add(1).min(total_pages);
    let on_prev = on_change_page.clone();
    let on_next = on_change_page;

    let pager = div()
        .px(px(density.pad_card))
        .py(px(if density.is_compact { 7.0 } else { 10.0 }))
        .border_t_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .text_size(px(density.fs_xs))
                .text_color(palette.text_muted)
                .child(format!(
                    "共 {} 场 · 第 {} / {} 页",
                    record.total_matches, record_page, total_pages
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
                    density,
                    move |w, cx| {
                        if record_page > 1 {
                            on_prev(prev_page, w, cx);
                        }
                    },
                ))
                .child(action_btn(
                    "rec-next-page",
                    "下一页",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    density,
                    move |w, cx| {
                        if record_page < total_pages {
                            on_next(next_page, w, cx);
                        }
                    },
                )),
        );

    card(palette, density)
        .p_0()
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(header)
        .child(filter_bar)
        .child(rows)
        .child(pager)
}

#[allow(clippy::too_many_arguments)]
fn render_match_row(
    idx: usize,
    m: &PlayerMatchSummary,
    task: Option<&AutoRecalculation>,
    v3: bool,
    is_selected: bool,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    palette: Palette,
    density: DensityMetrics,
    on_select: MatchKeyCb,
) -> impl IntoElement {
    let p = &m.my_participant;
    let (result, win_fg) = match (p.capture.win.available(), p.win) {
        (false, _) => ("未知", palette.text_muted),
        (true, true) => ("胜利", palette.green),
        (true, false) => ("失败", palette.red),
    };
    let fields = match_rating_fields(m);
    let work = RatingWork::for_summary(m.recalculating, task);
    let (delta_text, delta_color) = delta_display(fields.delta, palette);
    let (kda, ratio) = kda_text(p);
    let damage = captured_stat(
        p.capture.total_damage_to_champions,
        p.total_damage_to_champions,
    )
    .map_or_else(|| "—".into(), format_k);
    let plat = m.platform_id.clone();
    let gid = m.game_id;
    let match_key = format!("{plat}:{gid}");
    let badge_fs = (density.fs_xs - 0.5).max(10.0);
    let champ_sz = if density.is_compact { 30.0 } else { 34.0 };

    div()
        .id(gpui::SharedString::from(format!(
            "rec-match-row/{match_key}"
        )))
        .relative()
        .pl(px(density.pad_card))
        .pr(px(density.pad_card))
        .py(px(density.row_py))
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
                .flex_1()
                .flex()
                .items_center()
                .gap_3()
                .min_w_0()
                .child(
                    div()
                        .w(px(32.0))
                        .flex_shrink_0()
                        .text_size(px(density.fs_sm))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(win_fg)
                        .child(result),
                )
                .child(asset_icon_slot(
                    icon_cache.get(&format!("champ:{}", p.champion_id)),
                    champ_sz,
                    density.radius,
                    p.champion_id.to_string(),
                    palette,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap_2()
                                .child(
                                    div()
                                        .text_size(px(density.fs_sm))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.text_primary)
                                        .child(catalog.champion_name(p.champion_id)),
                                )
                                .when_some(m.season_id, |el, id| {
                                    el.child(badge_pill_sized(
                                        crate::seasons::season_label(id),
                                        palette.bg_elevated,
                                        palette.text_secondary,
                                        badge_fs,
                                    ))
                                })
                                .when(
                                    m.season_id != Some(crate::seasons::PRESEASON)
                                        && (!m.recalculating
                                            || m.rating_status != RatingStatus::Review),
                                    |el| el.child(status_badge(m.rating_status, palette, badge_fs)),
                                )
                                .when_some(fields.badge, |el, badge| {
                                    let (bg, fg) = match badge {
                                        "MVP" => (palette.amber_soft, palette.amber),
                                        "SVP" => (palette.blue_soft, palette.blue),
                                        _ => (palette.bg_elevated, palette.text_secondary),
                                    };
                                    el.child(badge_pill_sized(badge, bg, fg, badge_fs))
                                })
                                .children(honors::strip(
                                    "record",
                                    &match_key,
                                    p.participant_id,
                                    &m.honors,
                                    palette,
                                ))
                                .when_some(work, |el, work| {
                                    el.child(rating_work_badge(work, palette, badge_fs))
                                })
                                .when(fields.pending_publication, |el| {
                                    el.child(rating_work_badge(
                                        RatingWork::AwaitingPublication,
                                        palette,
                                        badge_fs,
                                    ))
                                })
                                .child(
                                    div()
                                        .text_size(px(badge_fs))
                                        .text_color(palette.text_secondary)
                                        .child(format!("名单 {} 人", m.matched_roster_count)),
                                ),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(density.fs_xs))
                                .text_color(palette.text_muted)
                                .child(format!(
                                    "{} · {} · {} · 伤害 {damage}",
                                    format_timestamp(m.game_creation_ms),
                                    format_duration(m.game_duration),
                                    m.platform_id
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
                                .text_size(px(density.fs_sm))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child(kda),
                        )
                        .child(
                            div()
                                .text_size(px((density.fs_xs - 0.5).max(10.0)))
                                .text_color(palette.text_muted)
                                .child(format!("KDA {ratio}")),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .text_size(px(density.fs_sm))
                        .text_color(palette.text_primary)
                        .child(contribution_text(fields.contribution, v3))
                        .child(
                            div()
                                .text_size(px(badge_fs))
                                .text_color(palette.text_muted)
                                .child("贡献"),
                        ),
                )
                .when(m.season_id != Some(crate::seasons::PRESEASON), |el| {
                    el.child(
                        div()
                            .w(px(50.0))
                            .flex()
                            .flex_col()
                            .items_end()
                            .text_size(px(density.fs_base))
                            .font_weight(FontWeight::BOLD)
                            .text_color(delta_color)
                            .child(delta_text)
                            .child(
                                div()
                                    .text_size(px(badge_fs))
                                    .text_color(palette.text_muted)
                                    .child(
                                        fields
                                            .score_after
                                            .map_or_else(|| "能力分".into(), |s| format!("{s} 分")),
                                    ),
                            ),
                    )
                }),
        )
}

fn format_k(val: i32) -> String {
    if val >= 1000 {
        format!("{:.1}k", val as f64 / 1000.0)
    } else {
        val.to_string()
    }
}

#[derive(Debug, PartialEq)]
struct MatchRatingFields<'a> {
    contribution: Option<f64>,
    badge: Option<&'a str>,
    delta: Option<i32>,
    score_after: Option<i32>,
    pending_publication: bool,
}

fn match_rating_fields(m: &PlayerMatchSummary) -> MatchRatingFields<'_> {
    let (delta, score_after) = if m.rating_status == RatingStatus::Rated
        && m.season_id != Some(crate::seasons::PRESEASON)
    {
        (m.delta, m.score_after)
    } else {
        (None, None)
    };
    MatchRatingFields {
        contribution: m.contribution_score,
        badge: m.badge.as_deref().filter(|badge| !badge.trim().is_empty()),
        delta,
        score_after,
        pending_publication: m.pending_publication,
    }
}

fn pick_stats(record: &PlayerRecordResponse, limit: usize) -> Option<&PlayerStats> {
    record
        .samples
        .iter()
        .find(|s| s.limit == limit)
        .map(|s| &s.stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use zhenxin_core::{PlayerProfile, StatSampleCounts, StatsSample};

    #[test]
    fn missing_sample_never_substitutes_unfiltered_totals() {
        let record = PlayerRecordResponse {
            player: PlayerProfile {
                stats: PlayerStats {
                    games_count: 37,
                    ..Default::default()
                },
                ..Default::default()
            },
            samples: vec![StatsSample {
                limit: 0,
                stats: PlayerStats::default(),
            }],
            ..Default::default()
        };
        assert!(pick_stats(&record, 20).is_none());
        assert_eq!(pick_stats(&record, 0).unwrap().games_count, 0);
    }

    #[test]
    fn archived_rows_keep_published_contribution_and_award_without_settlement() {
        let mut row = PlayerMatchSummary {
            rating_status: RatingStatus::Archived,
            contribution_score: Some(6.5),
            badge: Some("SVP".into()),
            delta: Some(-20),
            score_after: Some(1500),
            ..Default::default()
        };
        let archived = MatchRatingFields {
            contribution: Some(6.5),
            badge: Some("SVP"),
            delta: None,
            score_after: None,
            pending_publication: false,
        };
        assert_eq!(match_rating_fields(&row), archived);
        row.rating_status = RatingStatus::Review;
        assert_eq!(match_rating_fields(&row), archived);
        row.rating_status = RatingStatus::Archived;
        row.contribution_score = None;
        row.badge = None;
        assert_eq!(
            match_rating_fields(&row),
            MatchRatingFields {
                contribution: None,
                badge: None,
                ..archived
            }
        );
    }

    #[test]
    fn pending_publication_does_not_override_published_settlement() {
        let mut row = PlayerMatchSummary {
            rating_status: RatingStatus::Rated,
            delta: Some(0),
            score_after: Some(1500),
            pending_publication: true,
            ..Default::default()
        };
        assert_eq!(
            match_rating_fields(&row),
            MatchRatingFields {
                contribution: None,
                badge: None,
                delta: Some(0),
                score_after: Some(1500),
                pending_publication: true,
            },
        );
        row.rating_status = RatingStatus::Review;
        row.badge = Some("   ".into());
        let fields = match_rating_fields(&row);
        assert!(fields.pending_publication);
        assert_eq!(
            (fields.badge, fields.delta, fields.score_after),
            (None, None, None)
        );
    }

    #[test]
    fn automatic_queue_keeps_personal_match_settlement_and_manual_draft_separate() {
        let mut row = PlayerMatchSummary {
            rating_status: RatingStatus::Rated,
            pending_publication: true,
            recalculating: true,
            delta: Some(12),
            ..Default::default()
        };
        let task = AutoRecalculation {
            status: "failed".into(),
            ..Default::default()
        };
        assert_eq!(
            RatingWork::for_summary(row.recalculating, Some(&task)),
            Some(RatingWork::Failed)
        );
        assert!(match_rating_fields(&row).pending_publication);
        assert_eq!(match_rating_fields(&row).delta, Some(12));
        row.recalculating = false;
        assert_eq!(
            RatingWork::for_summary(row.recalculating, Some(&task)),
            None
        );
        assert!(match_rating_fields(&row).pending_publication);
    }

    #[test]
    fn preseason_replay_never_shows_ability_delta_or_score_after() {
        let row = PlayerMatchSummary {
            season_id: Some(crate::seasons::PRESEASON),
            rating_status: RatingStatus::Rated,
            delta: Some(20),
            score_after: Some(1520),
            contribution_score: Some(7.0),
            ..Default::default()
        };
        let fields = match_rating_fields(&row);
        assert_eq!((fields.delta, fields.score_after), (None, None));
        assert_eq!(fields.contribution, Some(7.0));
    }

    #[test]
    fn economy_statistics_use_independent_sample_counts_and_keep_real_zero() {
        let mut stats = PlayerStats {
            games_count: 9,
            damage_conversion_rate: 0.70,
            avg_cs_share: 0.14,
            avg_gold_share: 0.0,
            ..Default::default()
        };
        assert_eq!(economy_stat_texts(None), ["—", "—", "—"]);
        assert_eq!(economy_stat_texts(Some(&stats)), ["70%", "14.0%", "0.0%"]);
        stats.sample_counts = Some(StatSampleCounts {
            cs: 3,
            ..Default::default()
        });
        assert_eq!(economy_stat_texts(Some(&stats)), ["—", "14.0%", "—"]);
        let counts = stats.sample_counts.as_mut().unwrap();
        counts.cs = 0;
        counts.gold = 1;
        counts.conversion = 2;
        assert_eq!(economy_stat_texts(Some(&stats)), ["70%", "—", "0.0%"]);
    }

    #[test]
    fn contribution_window_keeps_missing_entries_and_uses_all_when_limit_is_zero() {
        let entries: Vec<_> = (0..105)
            .map(|n| RatingEntry {
                game_id: 105 - n,
                contribution_score: (n != 0).then_some(7.6),
                ..Default::default()
            })
            .collect();
        for limit in [20, 50, 100] {
            let window = trend_window(&entries, limit);
            assert_eq!(window.len(), limit);
            assert_eq!(contribution_text(window[0].contribution_score, false), "—");
            assert_eq!(
                window.iter().filter_map(|e| e.contribution_score).count(),
                limit - 1
            );
        }
        assert_eq!(trend_window(&entries, 0).len(), entries.len());
        assert_eq!(trend_window(&entries[..3], 20).len(), 3);
        assert!(trend_window(&[], 0).is_empty());
    }
}
