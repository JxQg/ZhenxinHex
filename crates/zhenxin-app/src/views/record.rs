//! 战绩主视图：玩家档案卡片、OpenSkill 评分趋势图、统计窗口切换、英雄筛选与分页对局列表。

use crate::state::RecordViewState;
use crate::theme::Palette;
use crate::ui::{badge_pill, confidence_badge, format_duration, format_timestamp};
use crate::views::{
    action_btn, asset_icon_slot, card, kpi_box, match_detail, section_title, ActionCb, MatchKeyCb,
    OptI32Cb, OverrideCb, StrCb, UsizeCb,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    div, px, Div, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    RenderImage, StatefulInteractiveElement as _, Styled as _,
};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use zhenxin_core::{
    PlayerMatchSummary, PlayerProfile, PlayerRecordResponse, PlayerStats, RatingEntry,
};

/// 战绩视图交互回调集合。
pub struct RecordCallbacks {
    pub on_select_sample: UsizeCb,
    pub on_filter_champion: OptI32Cb,
    pub on_change_page: UsizeCb,
    pub on_select_match: MatchKeyCb,
    pub on_close_match: ActionCb,
    pub on_open_player: StrCb,
    pub on_override_match: OverrideCb,
    pub on_sync_self: ActionCb,
    pub on_select_roster_player: StrCb,
}

/// 渲染战绩页主体内容。
#[allow(clippy::too_many_arguments)]
pub fn render_record_view(
    state: &RecordViewState,
    roster_players: &[PlayerProfile],
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    is_admin: bool,
    palette: Palette,
    cb: RecordCallbacks,
) -> Div {
    let mut root = div().w_full().flex().flex_col().gap_4();

    // 顶部玩家快捷切换条
    if !roster_players.is_empty() {
        let current_id = state.selected_player_id.as_deref().unwrap_or("");
        let switcher = card(palette)
            .py_2()
            .px_3()
            .flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(palette.text_muted)
                    .child("切换玩家:"),
            )
            .children(roster_players.iter().take(12).enumerate().map(|(i, p)| {
                let active = p.id == current_id;
                let pid = p.id.clone();
                let on_pick = cb.on_select_roster_player.clone();
                div()
                    .id(("rec-player-chip", i))
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .text_size(px(12.0))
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
                    .hover(|s| s.bg(palette.bg_hover))
                    .on_click(move |_, w, cx| on_pick(pid.clone(), w, cx))
                    .child(format!("{} ({})", p.display_name, p.rating.display_score))
            }));
        root = root.child(switcher);
    }

    if let Some(err) = &state.error {
        root = root.child(
            card(palette)
                .border_color(palette.red)
                .bg(palette.red_soft)
                .text_size(px(12.5))
                .text_color(palette.red)
                .child(err.clone()),
        );
    }

    let Some(record) = &state.record else {
        let empty_msg = if state.loading_record {
            "正在加载战绩数据..."
        } else {
            "暂无已选玩家战绩，请先在设置中连接服务端，或从左侧名单榜点击任意玩家查看。"
        };
        let on_sync = cb.on_sync_self.clone();
        return root.child(
            card(palette)
                .py_10()
                .flex()
                .flex_col()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .text_size(px(13.0))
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

    root = root.child(render_profile_card(
        record,
        state.sample_limit,
        palette,
        cb.on_select_sample.clone(),
        cb.on_sync_self.clone(),
    ));
    root = root.child(render_trend_chart(&record.entries, palette));

    if let Some(detail) = &state.selected_match {
        let on_close = cb.on_close_match.clone();
        root = root.child(match_detail::render_match_detail(
            detail,
            icon_cache,
            is_admin,
            palette,
            cb.on_open_player.clone(),
            cb.on_override_match.clone(),
            move |w, cx| on_close(w, cx),
        ));
    }

    root = root.child(render_match_list(state, record, icon_cache, palette, cb));
    root
}

fn render_profile_card(
    record: &PlayerRecordResponse,
    sample_limit: usize,
    palette: Palette,
    on_select_sample: UsizeCb,
    on_sync_self: ActionCb,
) -> Div {
    let p = &record.player;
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

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap_3()
        .child(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(18.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.text_primary)
                                .child(p.display_name.clone()),
                        )
                        .child(badge_pill(conf_label, palette.bg_elevated, conf_color))
                        .child(badge_pill(delta_text, palette.bg_elevated, delta_color)),
                )
                .child(div().flex().items_center().gap_2().flex_wrap().children(
                    p.accounts.iter().map(|a| {
                        let tag = if a.tag_line.is_empty() {
                            a.game_name.clone()
                        } else {
                            format!("{}#{}", a.game_name, a.tag_line)
                        };
                        let label = if a.is_primary {
                            format!("主 · {tag}")
                        } else {
                            tag
                        };
                        badge_pill(label, palette.bg_elevated, palette.text_secondary)
                    }),
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_4()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_end()
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(palette.text_muted)
                                .child("OpenSkill 展示分"),
                        )
                        .child(
                            div()
                                .text_size(px(26.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.accent)
                                .child(p.rating.display_score.to_string()),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(palette.text_muted)
                                .child(format!("μ {:.2} · σ {:.2}", p.rating.mu, p.rating.sigma)),
                        ),
                )
                .child(action_btn(
                    "rec-sync-btn",
                    "同步战绩",
                    palette.accent,
                    palette.accent_fg,
                    palette.accent_hover,
                    palette.accent,
                    move |w, cx| on_sync_self(w, cx),
                )),
        );

    let window_tabs = div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child("统计窗口:"),
        )
        .children(
            [
                (20_usize, "近20场"),
                (50, "近50场"),
                (100, "近100场"),
                (0, "全部"),
            ]
            .into_iter()
            .map(|(limit, label)| {
                let active = sample_limit == limit;
                let on_pick = on_select_sample.clone();
                div()
                    .id(("rec-win", limit))
                    .px(px(9.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .text_size(px(11.5))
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
        );

    let kpis = div()
        .flex()
        .gap_2()
        .flex_wrap()
        .child(kpi_box(
            "场次",
            stats.games_count.to_string(),
            palette.text_primary,
            palette,
        ))
        .child(kpi_box(
            "胜率",
            format!("{:.1}%", stats.win_rate * 100.0),
            palette.green,
            palette,
        ))
        .child(kpi_box(
            "KDA",
            format!("{:.2}", stats.kda),
            palette.accent,
            palette,
        ))
        .child(kpi_box(
            "参团率",
            format!("{:.1}%", stats.avg_kill_participation * 100.0),
            palette.text_primary,
            palette,
        ))
        .child(kpi_box(
            "伤害占比",
            format!("{:.1}%", stats.avg_damage_share * 100.0),
            palette.amber,
            palette,
        ))
        .child(kpi_box(
            "承伤占比",
            format!("{:.1}%", stats.avg_damage_taken_share * 100.0),
            palette.red,
            palette,
        ))
        .child(kpi_box(
            "治疗占比",
            format!("{:.1}%", stats.avg_heal_share * 100.0),
            palette.green,
            palette,
        ))
        .child(kpi_box(
            "经济占比",
            format!("{:.1}%", stats.avg_gold_share * 100.0),
            palette.text_secondary,
            palette,
        ));

    card(palette)
        .flex()
        .flex_col()
        .gap_3()
        .child(header)
        .child(window_tabs)
        .child(kpis)
}

fn render_trend_chart(entries: &[RatingEntry], palette: Palette) -> Div {
    // 接口按时间倒序返回，图表按升序从左到右展示最近最多 30 场。
    let mut points: Vec<&RatingEntry> = entries.iter().take(30).collect();
    points.reverse();

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .child(section_title("评分趋势（最近有效内战）", palette))
        .when_some(points.last(), |el, last| {
            el.child(
                div()
                    .text_size(px(11.5))
                    .text_color(palette.text_muted)
                    .child(format!(
                        "当前 {} 分 · 展示 {} 场",
                        last.score_after,
                        points.len()
                    )),
            )
        });

    if points.is_empty() {
        return card(palette).flex().flex_col().gap_2().child(header).child(
            div()
                .h(px(80.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .text_color(palette.text_muted)
                .child("暂无有效内战评分记录"),
        );
    }

    let min_s = points.iter().map(|e| e.score_after).min().unwrap_or(1500) - 20;
    let max_s = points.iter().map(|e| e.score_after).max().unwrap_or(1500) + 20;
    let span = (max_s - min_s).max(40) as f32;
    let chart_h = 112.0_f32;

    let bars = div()
        .h(px(chart_h))
        .px_2()
        .pt_2()
        .flex()
        .items_end()
        .gap_1()
        .border_b_1()
        .border_color(palette.border)
        .children(points.iter().map(|e| {
            let ratio = ((e.score_after - min_s) as f32 / span).clamp(0.08, 1.0);
            let h = (ratio * (chart_h - 24.0)).max(6.0);
            let c = if e.delta >= 0 {
                palette.green
            } else {
                palette.red
            };
            div()
                .flex_1()
                .min_w(px(6.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_end()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(9.5))
                        .text_color(palette.text_muted)
                        .child(e.score_after.to_string()),
                )
                .child(
                    div()
                        .w_full()
                        .max_w(px(20.0))
                        .h(px(h))
                        .rounded_t(px(3.0))
                        .bg(c),
                )
        }));

    let labels = div()
        .flex()
        .justify_between()
        .text_size(px(10.5))
        .text_color(palette.text_muted)
        .child(format!("最高 {}", max_s - 20))
        .child(format!("最低 {}", min_s + 20))
        .child("左旧右新");

    card(palette)
        .flex()
        .flex_col()
        .gap_2()
        .child(header)
        .child(bars)
        .child(labels)
}

fn render_match_list(
    state: &RecordViewState,
    record: &PlayerRecordResponse,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    palette: Palette,
    cb: RecordCallbacks,
) -> Div {
    let mut champs = BTreeSet::new();
    for m in &record.matches {
        champs.insert(m.my_participant.champion_id);
    }
    for e in &record.entries {
        champs.insert(e.champion_id);
    }

    let on_filter_all = cb.on_filter_champion.clone();
    let filter_bar = div()
        .flex()
        .items_center()
        .gap_2()
        .flex_wrap()
        .child(section_title("历史对局", palette))
        .child(
            div()
                .id("rec-champ-all")
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(5.0))
                .text_size(px(11.0))
                .cursor_pointer()
                .bg(if state.champion_filter.is_none() {
                    palette.accent_soft
                } else {
                    palette.bg_elevated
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
            let on_pick = cb.on_filter_champion.clone();
            div()
                .id(("rec-champ", cid as usize))
                .px(px(7.0))
                .py(px(2.0))
                .rounded(px(5.0))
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
                .on_click(move |_, w, cx| on_pick(Some(cid), w, cx))
                .child(format!("英雄 #{cid}"))
        }));

    let rows = if record.matches.is_empty() {
        div()
            .py_6()
            .flex()
            .justify_center()
            .text_size(px(12.5))
            .text_color(palette.text_muted)
            .child("当前筛选条件下暂无对局")
    } else {
        div().flex().flex_col().gap_1().children(
            record.matches.iter().enumerate().map(|(i, m)| {
                render_match_row(i, m, icon_cache, palette, cb.on_select_match.clone())
            }),
        )
    };

    let total_pages = record
        .total_matches
        .max(1)
        .div_ceil(record.page_size.max(1));
    let prev_page = state.page.saturating_sub(1).max(1);
    let next_page = (state.page + 1).min(total_pages);
    let on_prev = cb.on_change_page.clone();
    let on_next = cb.on_change_page.clone();

    let pager = div()
        .flex()
        .items_center()
        .justify_between()
        .pt_2()
        .border_t_1()
        .border_color(palette.border)
        .child(
            div()
                .text_size(px(11.5))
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
        .flex()
        .flex_col()
        .gap_3()
        .child(filter_bar)
        .child(rows)
        .child(pager)
}

fn render_match_row(
    idx: usize,
    m: &PlayerMatchSummary,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    palette: Palette,
    on_select: MatchKeyCb,
) -> impl IntoElement {
    let p = &m.my_participant;
    let win_bg = if p.win {
        palette.green_soft
    } else {
        palette.red_soft
    };
    let win_fg = if p.win { palette.green } else { palette.red };
    let (delta_text, delta_color) = match m.delta {
        Some(d) if d > 0 => (format!("+{d}"), palette.green),
        Some(d) if d < 0 => (format!("{d}"), palette.red),
        Some(_) => ("0".to_string(), palette.text_muted),
        None => ("—".to_string(), palette.text_muted),
    };
    let plat = m.platform_id.clone();
    let gid = m.game_id;

    div()
        .id(("rec-match-row", idx))
        .px_3()
        .py_2()
        .rounded(px(6.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .cursor_pointer()
        .hover(|s| s.bg(palette.bg_hover))
        .on_click(move |_, w, cx| on_select(plat.clone(), gid, w, cx))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(asset_icon_slot(
                    icon_cache.get(&format!("champ:{}", p.champion_id)),
                    34.0,
                    6.0,
                    p.champion_id.to_string(),
                    palette,
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(badge_pill(if p.win { "胜" } else { "败" }, win_bg, win_fg))
                                .child(badge_pill(
                                    if m.is_valid_custom {
                                        format!("内战 · {}人", m.matched_roster_count)
                                    } else {
                                        format!("未计入 · {}人", m.matched_roster_count)
                                    },
                                    if m.is_valid_custom {
                                        palette.accent_soft
                                    } else {
                                        palette.bg_elevated
                                    },
                                    if m.is_valid_custom {
                                        palette.accent
                                    } else {
                                        palette.text_muted
                                    },
                                ))
                                .child(
                                    div()
                                        .text_size(px(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(palette.text_primary)
                                        .child(format!("{}/{}/{}", p.kills, p.deaths, p.assists)),
                                ),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(palette.text_muted)
                                .child(format!(
                                    "{} · {} · {}",
                                    format_duration(m.game_duration),
                                    format_timestamp(m.game_creation_ms),
                                    m.platform_id
                                )),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(format!("伤害 {}", p.total_damage_to_champions)),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child(format!("经济 {}", p.gold_earned)),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(delta_color)
                        .child(delta_text),
                ),
        )
}

fn pick_stats(record: &PlayerRecordResponse, limit: usize) -> PlayerStats {
    record
        .samples
        .iter()
        .find(|s| s.limit == limit)
        .map(|s| s.stats.clone())
        .unwrap_or_else(|| record.player.stats.clone())
}
