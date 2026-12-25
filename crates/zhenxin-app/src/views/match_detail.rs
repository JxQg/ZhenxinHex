//! 主舞台宽屏详尽对局详情组件。
//!
//! 展示蓝红阵营完整战报：英雄中文名/图标、MVP/SVP 徽章、单局得分与评分变动、
//! KDA/参团率/经济补刀、输出/承伤/治疗占比条、召唤师技能、6+1 装备、海克斯强化
//! 以及非名单玩家一键加入名单和管理员覆写计入状态操作。

use crate::state::ParticipantAddTarget;
use crate::theme::Palette;
use crate::ui::{badge_pill, format_duration, format_timestamp};
use crate::views::{action_btn, asset_icon_slot, card, ActionCb, OverrideCb, StrCb};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    div, px, relative, App, Div, FontWeight, Hsla, InteractiveElement as _, IntoElement as _,
    ParentElement as _, RenderImage, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window,
};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use zhenxin_core::{
    score_match_participants, IngestParticipant, MatchDetailResponse, MatchParticipantScore,
    ParticipantRatingDelta, PlayerProfile,
};
use zhenxin_lcu::{normalize_augment_mode, GameAssetCatalog};

pub type ParticipantAddCb = Rc<dyn Fn(ParticipantAddTarget, &mut Window, &mut App)>;

/// 渲染嵌入中间主舞台的详尽对局详情卡片。
#[allow(clippy::too_many_arguments)]
pub fn render_match_detail_stage(
    detail: Option<&MatchDetailResponse>,
    loading: bool,
    detail_error: Option<&str>,
    detail_feedback: Option<(bool, &str)>,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    roster_players: &[PlayerProfile],
    is_admin: bool,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    palette: Palette,
    on_close: ActionCb,
    on_open_player: StrCb,
    on_add_participant: ParticipantAddCb,
    on_override: OverrideCb,
) -> Div {
    let close_btn = action_btn(
        "mds-close",
        "关闭详情",
        palette.bg_elevated,
        palette.text_secondary,
        palette.bg_hover,
        palette.border,
        move |w, cx| on_close(w, cx),
    );

    let Some(detail) = detail else {
        let status_text = if loading {
            "正在加载对局详情..."
        } else {
            "未获取到对局详情"
        };
        return card(palette)
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child("对局详情"),
                    )
                    .child(close_btn),
            )
            .when_some(detail_error, |el, err| el.child(error_banner(err, palette)))
            .when_some(detail_feedback, |el, (ok, msg)| {
                el.child(feedback_banner(ok, msg, palette))
            })
            .when(detail_error.is_none(), |el| {
                el.child(
                    div()
                        .py_6()
                        .flex()
                        .justify_center()
                        .text_size(px(12.0))
                        .text_color(palette.text_muted)
                        .child(status_text),
                )
            });
    };

    let m = &detail.match_data;
    let scores = score_match_participants(m);
    let delta_map: HashMap<&str, &ParticipantRatingDelta> = detail
        .deltas
        .iter()
        .map(|d| (d.puuid.as_str(), d))
        .collect();
    let mut roster_by_puuid: HashMap<&str, &PlayerProfile> = HashMap::new();
    for player in roster_players {
        for acc in &player.accounts {
            if !acc.puuid.is_empty() {
                roster_by_puuid.insert(acc.puuid.as_str(), player);
            }
        }
    }

    let mut groups: BTreeMap<i32, Vec<&IngestParticipant>> = BTreeMap::new();
    for p in &m.participants {
        groups.entry(p.team_id).or_default().push(p);
    }

    let validity_badge = match (detail.is_valid_custom, detail.manual_override) {
        (true, Some(true)) => badge_pill("手动计入", palette.green_soft, palette.green),
        (true, _) => badge_pill("有效内战", palette.green_soft, palette.green),
        (false, Some(false)) => badge_pill("手动排除", palette.red_soft, palette.red),
        (false, _) => badge_pill("未计入", palette.amber_soft, palette.amber),
    };

    let admin_controls = if is_admin && !loading {
        let plat_t = m.platform_id.clone();
        let plat_f = m.platform_id.clone();
        let plat_r = m.platform_id.clone();
        let gid = m.game_id;
        let cb_t = on_override.clone();
        let cb_f = on_override.clone();
        let cb_r = on_override;
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .child(action_btn(
                    "mds-ov-include",
                    "强制计入",
                    palette.green_soft,
                    palette.green,
                    palette.bg_hover,
                    palette.green,
                    move |w, cx| cb_t(plat_t.clone(), gid, Some(true), w, cx),
                ))
                .child(action_btn(
                    "mds-ov-exclude",
                    "强制排除",
                    palette.red_soft,
                    palette.red,
                    palette.bg_hover,
                    palette.red,
                    move |w, cx| cb_f(plat_f.clone(), gid, Some(false), w, cx),
                ))
                .when(detail.manual_override.is_some(), |el| {
                    el.child(action_btn(
                        "mds-ov-auto",
                        "恢复自动",
                        palette.bg_elevated,
                        palette.text_secondary,
                        palette.bg_hover,
                        palette.border,
                        move |w, cx| cb_r(plat_r.clone(), gid, None, w, cx),
                    ))
                }),
        )
    } else {
        None
    };

    let header = div()
        .px(px(14.0))
        .py(px(10.0))
        .border_b_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .flex()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap_2()
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .flex_wrap()
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.text_primary)
                                .child(format!("对局 #{} · {}", m.game_id, m.platform_id)),
                        )
                        .child(badge_pill(
                            mode_label(&m.game_mode, m.queue_id, m.map_id),
                            palette.accent_soft,
                            palette.accent,
                        ))
                        .child(validity_badge)
                        .when(loading, |el| {
                            el.child(badge_pill("更新中", palette.accent_soft, palette.accent))
                        }),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_muted)
                        .child(format!(
                            "{} · 时长 {} · 命中名单 {} 人",
                            format_timestamp(m.game_creation_ms),
                            format_duration(m.game_duration),
                            detail.matched_roster_count
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap(px(6.0))
                .when_some(admin_controls, |el, c| el.child(c))
                .child(close_btn),
        );

    let match_key = format!("{}:{}", m.platform_id, m.game_id);
    let mut body = div().p_3().flex().flex_col().gap_3();
    if let Some(err) = detail_error {
        body = body.child(error_banner(err, palette));
    }
    if let Some((ok, msg)) = detail_feedback {
        body = body.child(feedback_banner(ok, msg, palette));
    }
    for (team_id, members) in groups {
        body = body.child(render_team_block(
            &match_key,
            &m.game_mode,
            team_id,
            &members,
            &m.platform_id,
            &scores,
            &delta_map,
            &roster_by_puuid,
            icon_cache,
            catalog,
            can_add_member,
            enrolling_puuids,
            palette,
            on_open_player.clone(),
            on_add_participant.clone(),
        ));
    }

    card(palette)
        .p_0()
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(header)
        .child(body)
}

#[allow(clippy::too_many_arguments)]
fn render_team_block(
    match_key: &str,
    game_mode: &str,
    team_id: i32,
    team: &[&IngestParticipant],
    match_platform_id: &str,
    scores: &HashMap<i32, MatchParticipantScore>,
    delta_map: &HashMap<&str, &ParticipantRatingDelta>,
    roster_by_puuid: &HashMap<&str, &PlayerProfile>,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    palette: Palette,
    on_open_player: StrCb,
    on_add_participant: ParticipantAddCb,
) -> Div {
    let won = team.first().is_some_and(|p| p.win);
    let (title, accent, tint_bg) = match team_id {
        100 => ("蓝方 BLUE".to_string(), palette.blue, palette.blue_team_bg),
        200 => ("红方 RED".to_string(), palette.red, palette.red_team_bg),
        other => (
            format!("阵营 #{other}"),
            palette.accent,
            palette.bg_elevated,
        ),
    };
    let total_k: i64 = team.iter().map(|p| i64::from(p.kills)).sum();
    let total_d: i64 = team.iter().map(|p| i64::from(p.deaths)).sum();
    let total_a: i64 = team.iter().map(|p| i64::from(p.assists)).sum();
    let total_dmg: i64 = team
        .iter()
        .map(|p| i64::from(p.total_damage_to_champions))
        .sum();
    let total_gold: i64 = team.iter().map(|p| i64::from(p.gold_earned)).sum();

    let team_header = div()
        .px_3()
        .py(px(6.0))
        .bg(tint_bg)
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
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(accent)
                        .child(title),
                )
                .child(badge_pill(
                    if won { "胜利" } else { "失败" },
                    if won {
                        palette.green_soft
                    } else {
                        palette.red_soft
                    },
                    if won { palette.green } else { palette.red },
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .text_size(px(11.0))
                .text_color(palette.text_secondary)
                .child(format!("K/D/A {total_k}/{total_d}/{total_a}"))
                .child(format!("总输出 {}", format_k(total_dmg)))
                .child(format!("总经济 {}", format_k(total_gold))),
        );

    div()
        .rounded(px(4.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_card)
        .overflow_hidden()
        .child(team_header)
        .children(team.iter().map(|p| {
            let delta = delta_map.get(p.puuid.as_str()).copied();
            let p_score = scores.get(&p.participant_id);
            render_participant_row(
                match_key,
                game_mode,
                p,
                match_platform_id,
                accent,
                p_score,
                delta,
                roster_by_puuid,
                icon_cache,
                catalog,
                can_add_member,
                enrolling_puuids,
                palette,
                on_open_player.clone(),
                on_add_participant.clone(),
            )
        }))
}

#[allow(clippy::too_many_arguments)]
fn render_participant_row(
    match_key: &str,
    game_mode: &str,
    p: &IngestParticipant,
    match_platform_id: &str,
    team_accent: Hsla,
    p_score: Option<&MatchParticipantScore>,
    delta: Option<&ParticipantRatingDelta>,
    roster_by_puuid: &HashMap<&str, &PlayerProfile>,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    catalog: &GameAssetCatalog,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    palette: Palette,
    on_open_player: StrCb,
    on_add_participant: ParticipantAddCb,
) -> Div {
    let champ_name = catalog.champion_name(p.champion_id);
    let (is_roster, roster_id, live_name) = if !roster_by_puuid.is_empty() {
        let live = (!p.puuid.is_empty())
            .then(|| roster_by_puuid.get(p.puuid.as_str()).copied())
            .flatten();
        (
            live.is_some(),
            live.map(|rp| rp.id.clone()),
            live.map(|rp| rp.display_name.clone()),
        )
    } else {
        (
            delta.is_some_and(|d| d.is_roster_member),
            delta.and_then(|d| d.player_id.clone()),
            delta.and_then(|d| d.display_name.clone()),
        )
    };
    let player_label = live_name
        .filter(|s| !s.is_empty())
        .or_else(|| {
            delta
                .and_then(|d| d.display_name.clone())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| {
            if !p.game_name.is_empty() && !p.tag_line.is_empty() {
                format!("{}#{}", p.game_name, p.tag_line)
            } else if !p.game_name.is_empty() {
                p.game_name.clone()
            } else {
                champ_name.clone()
            }
        });

    let kda_ratio =
        (i64::from(p.kills) + i64::from(p.assists)) as f64 / i64::from(p.deaths).max(1) as f64;
    let cs = i64::from(p.total_minions_killed) + i64::from(p.neutral_minions_killed);
    let score_val = p_score.map(|s| s.score).unwrap_or(0.0);
    let kp_pct = p_score
        .map(|s| s.kill_participation.clamp(0.0, 1.0) * 100.0)
        .unwrap_or(0.0);
    let dmg_share = p_score.map(|s| s.damage_share).unwrap_or(0.0);
    let taken_share = p_score.map(|s| s.damage_taken_share).unwrap_or(0.0);
    let heal_share = p_score.map(|s| s.heal_share).unwrap_or(0.0);
    let is_mvp = p_score.is_some_and(|s| s.is_mvp);
    let is_svp = p_score.is_some_and(|s| s.is_svp);

    let (delta_text, delta_color) = match delta.and_then(|d| d.delta) {
        Some(d) if d > 0 => (format!("+{d}"), palette.green),
        Some(d) if d < 0 => (format!("{d}"), palette.red),
        Some(_) => ("0".to_string(), palette.text_muted),
        None if is_roster => ("未计".to_string(), palette.text_muted),
        None => ("路人".to_string(), palette.text_muted),
    };

    let player_el_id = SharedString::from(format!("mds-player-{match_key}-{}", p.participant_id));
    let add_el_id = SharedString::from(format!("mds-add-{match_key}-{}", p.participant_id));
    let can_show_add = !is_roster && !p.puuid.is_empty() && can_add_member;
    let is_enrolling = enrolling_puuids.contains(p.puuid.as_str());
    let target_plat = if !p.platform_id.trim().is_empty() {
        p.platform_id.trim().to_string()
    } else {
        match_platform_id.trim().to_string()
    };
    let add_btn = if can_show_add {
        if is_enrolling {
            Some(badge_pill("加入中...", palette.accent_soft, palette.accent).into_any_element())
        } else {
            let target = ParticipantAddTarget {
                puuid: p.puuid.clone(),
                platform_id: target_plat,
                game_name: p.game_name.clone(),
                tag_line: p.tag_line.clone(),
                display_name: player_label.clone(),
            };
            Some(
                div()
                    .id(add_el_id)
                    .px(px(6.0))
                    .py(px(1.5))
                    .rounded(px(3.0))
                    .bg(palette.accent_soft)
                    .border_1()
                    .border_color(palette.accent)
                    .text_size(px(10.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.accent)
                    .cursor_pointer()
                    .flex_shrink_0()
                    .hover(|s| s.bg(palette.bg_hover))
                    .on_click(move |_, w, cx| on_add_participant(target.clone(), w, cx))
                    .child("+ 入名单")
                    .into_any_element(),
            )
        }
    } else {
        None
    };

    let aug_mode = normalize_augment_mode(game_mode);

    let top_row = div()
        .flex()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap_3()
        .child(
            div()
                .flex_1()
                .min_w(px(160.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(asset_icon_slot(
                    icon_cache.get(&format!("champ:{}", p.champion_id)),
                    36.0,
                    4.0,
                    p.champion_id.to_string(),
                    palette,
                ))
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
                                .gap(px(6.0))
                                .flex_wrap()
                                .child(
                                    div()
                                        .id(player_el_id)
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if is_roster {
                                            palette.text_primary
                                        } else {
                                            palette.text_secondary
                                        })
                                        .when_some(roster_id, |el, pid| {
                                            el.cursor_pointer()
                                                .hover(|s| s.text_color(palette.accent))
                                                .on_click(move |_, w, cx| {
                                                    on_open_player(pid.clone(), w, cx);
                                                })
                                        })
                                        .child(player_label),
                                )
                                .when(is_mvp, |el| {
                                    el.child(badge_pill("MVP", palette.amber_soft, palette.amber))
                                })
                                .when(is_svp, |el| {
                                    el.child(badge_pill("SVP", palette.blue_soft, palette.blue))
                                })
                                .when_some(add_btn, |el, btn| el.child(btn)),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(11.0))
                                .text_color(palette.text_muted)
                                .child(champ_name),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .flex_wrap()
                .child(
                    div()
                        .w(px(68.0))
                        .flex()
                        .flex_col()
                        .items_end()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(if is_mvp {
                                    palette.amber
                                } else if is_svp {
                                    palette.blue
                                } else {
                                    palette.accent
                                })
                                .child(format!("{score_val:.1} 分")),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(delta_color)
                                .child(delta_text),
                        ),
                )
                .child(
                    div()
                        .w(px(86.0))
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
                                .child(format!("KDA {kda_ratio:.2} · 参团 {kp_pct:.0}%")),
                        ),
                )
                .child(
                    div()
                        .w(px(80.0))
                        .flex()
                        .flex_col()
                        .items_end()
                        .text_size(px(10.5))
                        .text_color(palette.text_muted)
                        .child(format!("经济 {}", format_k(i64::from(p.gold_earned))))
                        .child(format!("补刀 {cs}")),
                )
                .child(
                    div()
                        .min_w(px(180.0))
                        .max_w(px(230.0))
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(3.0))
                        .child(stat_bar(
                            "输出",
                            i64::from(p.total_damage_to_champions),
                            dmg_share,
                            team_accent,
                            palette,
                        ))
                        .child(stat_bar(
                            "承伤",
                            i64::from(p.total_damage_taken),
                            taken_share,
                            palette.amber,
                            palette,
                        ))
                        .child(stat_bar(
                            "治疗",
                            i64::from(p.total_heal),
                            heal_share,
                            palette.green,
                            palette,
                        )),
                ),
        );

    let spells: Vec<i32> = [p.spell1_id, p.spell2_id]
        .into_iter()
        .filter(|&id| id > 0)
        .collect();
    let items: Vec<i32> = p.items.into_iter().filter(|&id| id > 0).collect();
    let augments: Vec<i32> = p.augments.into_iter().filter(|&id| id > 0).collect();

    let loadout_row = div()
        .pt(px(6.0))
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(8.0))
        .when(!spells.is_empty(), |el| {
            el.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.0))
                    .children(spells.into_iter().map(|sid| {
                        asset_chip(
                            icon_cache.get(&format!("spell:{sid}")),
                            18.0,
                            catalog.spell_name(sid),
                            palette.bg_elevated,
                            palette.border,
                            palette.text_secondary,
                            palette,
                        )
                    })),
            )
        })
        .when(!items.is_empty(), |el| {
            el.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.0))
                    .children(items.into_iter().map(|iid| {
                        asset_chip(
                            icon_cache.get(&format!("item:{iid}")),
                            20.0,
                            catalog.item_name(iid),
                            palette.bg_elevated,
                            palette.border,
                            palette.text_primary,
                            palette,
                        )
                    })),
            )
        })
        .when(!augments.is_empty(), |el| {
            el.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.0))
                    .children(augments.into_iter().map(|aid| {
                        let mode_key = if aug_mode.is_empty() {
                            format!("aug:{aid}")
                        } else {
                            format!("aug:{aug_mode}:{aid}")
                        };
                        let img = icon_cache
                            .get(&mode_key)
                            .or_else(|| icon_cache.get(&format!("aug:{aid}")));
                        asset_chip(
                            img,
                            20.0,
                            catalog.augment_name_for_mode(game_mode, aid),
                            palette.accent_soft,
                            palette.accent,
                            palette.accent,
                            palette,
                        )
                    })),
            )
        });

    div()
        .px_3()
        .py(px(9.0))
        .border_t_1()
        .border_color(palette.border)
        .hover(|s| s.bg(palette.bg_hover))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(top_row)
        .when(
            !p.items.iter().all(|&id| id <= 0)
                || p.spell1_id > 0
                || p.spell2_id > 0
                || !p.augments.iter().all(|&id| id <= 0),
            |el| el.child(loadout_row),
        )
}

fn stat_bar(label: &'static str, value: i64, share: f64, color: Hsla, palette: Palette) -> Div {
    let safe_share = if share.is_finite() {
        share.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let ratio = if value <= 0 || safe_share <= 0.0 {
        0.0_f32
    } else {
        (safe_share as f32).clamp(0.02, 1.0)
    };
    let share_pct = safe_share * 100.0;
    div()
        .flex()
        .items_center()
        .gap(px(5.0))
        .text_size(px(10.0))
        .child(
            div()
                .w(px(24.0))
                .flex_shrink_0()
                .text_color(palette.text_muted)
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .h(px(5.0))
                .rounded(px(2.0))
                .bg(palette.bg_elevated)
                .overflow_hidden()
                .child(div().h_full().w(relative(ratio)).bg(color)),
        )
        .child(
            div()
                .w(px(74.0))
                .flex_shrink_0()
                .flex()
                .justify_end()
                .text_color(palette.text_secondary)
                .child(format!("{} ({share_pct:.0}%)", format_k(value))),
        )
}

fn asset_chip(
    img: Option<&Arc<RenderImage>>,
    size_px: f32,
    label: String,
    bg: Hsla,
    border: Hsla,
    fg: Hsla,
    palette: Palette,
) -> Div {
    div()
        .px(px(5.0))
        .py(px(2.0))
        .rounded(px(3.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .gap(px(4.0))
        .child(asset_icon_slot(img, size_px, 2.0, "", palette))
        .child(div().text_size(px(10.5)).text_color(fg).child(label))
}

fn feedback_banner(ok: bool, msg: &str, palette: Palette) -> Div {
    let (bg, border, fg) = if ok {
        (palette.green_soft, palette.green, palette.green)
    } else {
        (palette.red_soft, palette.red, palette.red)
    };
    div()
        .px_2()
        .py(px(6.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .text_size(px(11.5))
        .text_color(fg)
        .child(msg.to_string())
}

fn error_banner(err: &str, palette: Palette) -> Div {
    div()
        .px_2()
        .py(px(6.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(palette.red)
        .bg(palette.red_soft)
        .text_size(px(11.5))
        .text_color(palette.red)
        .child(err.to_string())
}

fn mode_label(game_mode: &str, queue_id: i32, map_id: i32) -> &'static str {
    match (game_mode, queue_id, map_id) {
        ("ARAM", _, _) | (_, 450, _) => "极地大乱斗",
        ("CHERRY", _, _) | (_, 1700, _) => "斗魂竞技场",
        ("URF", _, _) => "无限火力",
        ("ONEFORALL", _, _) => "克隆大作战",
        (_, 0, 12) => "自定义大乱斗",
        (_, 0, 11) => "自定义峡谷",
        ("CLASSIC", _, _) => "召唤师峡谷",
        ("KIWI", _, _) => "海克斯大乱斗",
        _ => "自定义内战",
    }
}

fn format_k(val: i64) -> String {
    if val >= 1000 {
        format!("{:.1}k", val as f64 / 1000.0)
    } else {
        val.to_string()
    }
}
