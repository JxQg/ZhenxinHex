//! 战绩主视图：紧凑 Hero 档案（评分大字 + 4 格核心 KPI + 五维表现条 + 走势图）与历史战绩列表。

use crate::state::{RecordViewState, SummonerSnapshot};
use crate::theme::{DensityMetrics, Palette};
use crate::ui::{badge_pill_sized, confidence_badge, format_duration, format_timestamp};
use crate::views::{
    action_btn, asset_icon_slot, card, five_dim_bars, section_title, ActionCb, MatchKeyCb,
    OptI32Cb, UsizeCb,
};
use gpui::component::button::Button;
use gpui::component::popover::Popover;
use gpui::component::scroll::ScrollableElement as _;
use gpui::component::{IconName, Selectable as _, Sizable as _};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, px, Anchor, Div, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    RenderImage, StatefulInteractiveElement as _, Styled as _,
};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use zhenxin_core::{
    ChampionCount, PlayerMatchSummary, PlayerProfile, PlayerRecordResponse, PlayerStats,
    RatingEntry, MIN_RANKED_GAMES,
};
use zhenxin_lcu::{champion_role_label, GameAssetCatalog};

const TOP_CHAMPION_FILTERS: usize = 5;

/// 战绩视图交互回调集合。
pub struct RecordCallbacks {
    pub on_select_sample: UsizeCb,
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
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    roster_players: &[PlayerProfile],
    lcu_summoner: Option<&SummonerSnapshot>,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    palette: Palette,
    density: DensityMetrics,
    cb: RecordCallbacks,
) -> Div {
    let mut root = div().w_full().flex().flex_col().gap(px(density.gap));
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

    root = root.child(render_hero_card(
        record,
        state.sample_limit,
        state.champion_filter,
        icon_cache,
        catalog,
        palette,
        density,
        cb.on_sync_self.clone(),
        cb.on_filter_champion.clone(),
    ));
    root = root.child(render_match_list(
        state,
        record,
        icon_cache,
        catalog,
        palette,
        density,
        cb.on_select_sample,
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
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    palette: Palette,
    density: DensityMetrics,
    on_sync_self: ActionCb,
    on_filter_champion: OptI32Cb,
) -> Div {
    let p = &record.player;
    let ranked = p.rating.games_count >= MIN_RANKED_GAMES;
    let (conf_label, conf_color) = confidence_badge(p.rating.confidence, palette);
    let stats = pick_stats(record, sample_limit);
    let champ_counts = collect_champion_counts(record);
    let top_three = &champ_counts[..champ_counts.len().min(3)];
    let top_roles = summarize_top_roles(&champ_counts, catalog);
    let badge_fs = (density.fs_xs - 0.5).max(10.0);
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

    let dmg_conv_text = if stats.damage_conversion_rate > 0.0 {
        format!("{:.0}%", stats.damage_conversion_rate * 100.0)
    } else {
        "—".to_string()
    };
    let cs_share_text = if stats.games_count > 0 {
        format!("{:.1}%", stats.avg_cs_share * 100.0)
    } else {
        "—".to_string()
    };
    let gold_share_text = if stats.games_count > 0 {
        format!("{:.1}%", stats.avg_gold_share * 100.0)
    } else {
        "—".to_string()
    };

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
                    "场次",
                    stats.games_count.to_string(),
                    false,
                    palette,
                    density,
                ))
                .child(hero_kpi_cell(
                    "胜率",
                    format!("{:.1}%", stats.win_rate * 100.0),
                    true,
                    palette,
                    density,
                ))
                .child(hero_kpi_cell(
                    "总战绩",
                    format!("{}W {}L", p.rating.wins, p.rating.losses),
                    true,
                    palette,
                    density,
                ))
                .child(hero_kpi_cell(
                    "KDA",
                    format!("{:.2}", stats.kda),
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
                    dmg_conv_text,
                    false,
                    palette,
                    density,
                ))
                .child(hero_kpi_cell(
                    "补刀比",
                    cs_share_text,
                    true,
                    palette,
                    density,
                ))
                .child(hero_kpi_cell(
                    "经济比",
                    gold_share_text,
                    true,
                    palette,
                    density,
                )),
        );

    let top_champ_icon_sz = if density.is_compact { 22.0 } else { 26.0 };
    let champ_profile_bar =
        div()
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
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px((density.fs_xs - 0.5).max(10.5)))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_muted)
                            .child("常玩英雄 · 定位"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .flex_wrap()
                            .when(top_roles.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px((density.fs_xs - 0.5).max(10.5)))
                                        .text_color(palette.text_muted)
                                        .child("暂无定位统计"),
                                )
                            })
                            .children(top_roles.iter().enumerate().map(
                                |(idx, (role_label, pct))| {
                                    let (bg, fg) = if idx == 0 {
                                        (palette.accent_soft, palette.accent)
                                    } else {
                                        (palette.bg_card, palette.text_secondary)
                                    };
                                    badge_pill_sized(
                                        format!("{role_label} {pct:.0}%"),
                                        bg,
                                        fg,
                                        badge_fs,
                                    )
                                },
                            )),
                    ),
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
                                    conf_label,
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
                                        .text_size(px(if ranked {
                                            density.fs_hero
                                        } else {
                                            density.fs_title + 1.0
                                        }))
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
                                        .text_size(px(density.fs_xs))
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
                            density,
                            move |w, cx| on_sync_self(w, cx),
                        )),
                ),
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
        .child(five_dim_bars(&stats, palette, density))
        .child(render_compact_trend(&record.entries, palette, density));

    card(palette, density)
        .flex()
        .items_center()
        .gap_4()
        .flex_wrap()
        .child(left_col)
        .child(right_col)
}

fn summarize_top_roles(
    champ_counts: &[ChampionCount],
    catalog: &GameAssetCatalog,
) -> Vec<(&'static str, f64)> {
    let mut weights: HashMap<&'static str, f64> = HashMap::new();
    let mut total_weight = 0.0_f64;
    for entry in champ_counts {
        let roles = catalog.champion_roles(entry.champion_id);
        if roles.is_empty() {
            continue;
        }
        let base = entry.count as f64;
        let mut matched = Vec::new();
        for raw in roles {
            if let Some(label) = champion_role_label(raw) {
                matched.push(label);
            }
        }
        if matched.is_empty() {
            continue;
        }
        // 主定位权重 1.0，副定位权重 0.5，避免双定位英雄稀释核心偏好
        let denom = 1.0 + 0.5 * (matched.len().saturating_sub(1) as f64);
        for (idx, label) in matched.into_iter().enumerate() {
            let w = base * if idx == 0 { 1.0 } else { 0.5 } / denom;
            *weights.entry(label).or_insert(0.0) += w;
            total_weight += w;
        }
    }
    if total_weight <= 0.0 {
        return Vec::new();
    }
    let mut ranked: Vec<(&'static str, f64)> = weights
        .into_iter()
        .map(|(label, w)| (label, (w / total_weight) * 100.0))
        .collect();
    ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    ranked.truncate(2);
    ranked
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

fn render_compact_trend(entries: &[RatingEntry], palette: Palette, density: DensityMetrics) -> Div {
    let mut points: Vec<&RatingEntry> = entries.iter().take(20).collect();
    points.reverse();

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .text_size(px(density.fs_xs))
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
                .text_size(px(density.fs_xs))
                .text_color(palette.text_muted)
                .child("暂无有效内战评分记录"),
        );
    }

    let min_s = points.iter().map(|e| e.score_after).min().unwrap_or(1500) - 16;
    let max_s = points.iter().map(|e| e.score_after).max().unwrap_or(1500) + 16;
    let span = (max_s - min_s).max(32) as f32;
    let chart_h = if density.is_compact {
        56.0_f32
    } else {
        66.0_f32
    };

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

fn collect_champion_counts(record: &PlayerRecordResponse) -> Vec<ChampionCount> {
    if !record.champion_counts.is_empty() {
        let mut list: Vec<ChampionCount> = record
            .champion_counts
            .iter()
            .filter(|c| c.champion_id > 0 && c.count > 0)
            .cloned()
            .collect();
        list.sort_by(|a, b| {
            b.count
                .cmp(&a.count)
                .then_with(|| a.champion_id.cmp(&b.champion_id))
        });
        return list;
    }
    // 兼容旧版服务端：按已返回对局去重统计英雄使用次数
    let mut seen_games: HashSet<(&str, i64)> = HashSet::new();
    let mut counts: HashMap<i32, usize> = HashMap::new();
    for m in &record.matches {
        let cid = m.my_participant.champion_id;
        if cid > 0 && seen_games.insert((m.platform_id.as_str(), m.game_id)) {
            *counts.entry(cid).or_insert(0) += 1;
        }
    }
    for e in &record.entries {
        if e.champion_id > 0 && seen_games.insert((e.platform_id.as_str(), e.game_id)) {
            *counts.entry(e.champion_id).or_insert(0) += 1;
        }
    }
    let mut list: Vec<ChampionCount> = counts
        .into_iter()
        .map(|(champion_id, count)| ChampionCount { champion_id, count })
        .collect();
    list.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.champion_id.cmp(&b.champion_id))
    });
    list
}

#[allow(clippy::too_many_arguments)]
fn render_match_list(
    state: &RecordViewState,
    record: &PlayerRecordResponse,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    palette: Palette,
    density: DensityMetrics,
    on_select_sample: UsizeCb,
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
        .child(section_title("历史战绩", palette, density))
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
        );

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

    let rows = if record.matches.is_empty() {
        div()
            .py_6()
            .flex()
            .justify_center()
            .text_size(px(density.fs_sm))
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
                    density,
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
                    density,
                    move |w, cx| on_prev(prev_page, w, cx),
                ))
                .child(action_btn(
                    "rec-next-page",
                    "下一页",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    density,
                    move |w, cx| on_next(next_page, w, cx),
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
    is_selected: bool,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    palette: Palette,
    density: DensityMetrics,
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
    let badge_fs = (density.fs_xs - 0.5).max(10.0);
    let champ_sz = if density.is_compact { 30.0 } else { 34.0 };

    div()
        .id(("rec-match-row", idx))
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
                        .child(if p.win { "胜利" } else { "失败" }),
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
                                        .text_size(px(density.fs_sm))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(palette.text_primary)
                                        .child(catalog.champion_name(p.champion_id)),
                                )
                                .child(badge_pill_sized(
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
                                    badge_fs,
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(density.fs_xs))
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
                                .text_size(px(density.fs_sm))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child(format!("{}/{}/{}", p.kills, p.deaths, p.assists)),
                        )
                        .child(
                            div()
                                .text_size(px((density.fs_xs - 0.5).max(10.0)))
                                .text_color(palette.text_muted)
                                .child(format!("KDA {:.2}", kda_ratio)),
                        ),
                )
                .child(
                    div()
                        .w(px(40.0))
                        .flex()
                        .justify_end()
                        .text_size(px(density.fs_base))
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
