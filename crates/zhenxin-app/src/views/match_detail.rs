//! 单场对局 10 人详情面板（蓝红分队、出装/技能图标、评分增减与管理员手工覆写）。

use crate::theme::Palette;
use crate::ui::{badge_pill, format_duration, format_timestamp};
use crate::views::{action_btn, asset_icon_slot, card, OverrideCb, StrCb};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    div, px, App, Div, FontWeight, InteractiveElement as _, ParentElement as _, RenderImage,
    Stateful, StatefulInteractiveElement as _, Styled as _, Window,
};
use std::collections::HashMap;
use std::sync::Arc;
use zhenxin_core::{IngestParticipant, MatchDetailResponse, ParticipantRatingDelta};

/// 渲染单场对局详情卡片。
#[allow(clippy::too_many_arguments)]
pub fn render_match_detail(
    detail: &MatchDetailResponse,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    is_admin: bool,
    palette: Palette,
    on_open_player: StrCb,
    on_override: OverrideCb,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    let m = &detail.match_data;
    let delta_map: HashMap<&str, &ParticipantRatingDelta> = detail
        .deltas
        .iter()
        .map(|d| (d.puuid.as_str(), d))
        .collect();

    let blue_team: Vec<&IngestParticipant> =
        m.participants.iter().filter(|p| p.team_id == 100).collect();
    let red_team: Vec<&IngestParticipant> =
        m.participants.iter().filter(|p| p.team_id == 200).collect();

    let validity_badge = match (detail.is_valid_custom, detail.manual_override) {
        (true, Some(true)) => badge_pill("有效内战 · 手动计入", palette.green_soft, palette.green),
        (true, _) => badge_pill("有效内战", palette.green_soft, palette.green),
        (false, Some(false)) => badge_pill("未计入 · 手动排除", palette.red_soft, palette.red),
        (false, _) => badge_pill("未计入", palette.bg_elevated, palette.text_muted),
    };

    let mut header = div()
        .flex()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap_2()
        .pb_3()
        .border_b_1()
        .border_color(palette.border)
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child(format!("对局详情 #{}", m.game_id)),
                )
                .child(validity_badge)
                .child(badge_pill(
                    format!("命中名单 {} 人", detail.matched_roster_count),
                    palette.accent_soft,
                    palette.accent,
                ))
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(palette.text_muted)
                        .child(format!(
                            "{} · {} · {} · {}",
                            m.platform_id,
                            m.game_mode,
                            format_duration(m.game_duration),
                            format_timestamp(m.game_creation_ms)
                        )),
                ),
        );

    let mut actions = div().flex().items_center().gap_2();
    if is_admin {
        let plat_t = m.platform_id.clone();
        let gid = m.game_id;
        let cb_t = on_override.clone();
        actions = actions.child(action_btn(
            "md-force-include",
            "强制计入",
            palette.green_soft,
            palette.green,
            palette.bg_hover,
            palette.green,
            move |w, cx| cb_t(plat_t.clone(), gid, Some(true), w, cx),
        ));
        let plat_f = m.platform_id.clone();
        let cb_f = on_override.clone();
        actions = actions.child(action_btn(
            "md-force-exclude",
            "强制排除",
            palette.red_soft,
            palette.red,
            palette.bg_hover,
            palette.red,
            move |w, cx| cb_f(plat_f.clone(), gid, Some(false), w, cx),
        ));
        if detail.manual_override.is_some() {
            let plat_r = m.platform_id.clone();
            let cb_r = on_override.clone();
            actions = actions.child(action_btn(
                "md-restore-auto",
                "恢复自动",
                palette.bg_elevated,
                palette.text_secondary,
                palette.bg_hover,
                palette.border,
                move |w, cx| cb_r(plat_r.clone(), gid, None, w, cx),
            ));
        }
    }
    actions = actions.child(action_btn(
        "md-close",
        "收起",
        palette.bg_elevated,
        palette.text_secondary,
        palette.bg_hover,
        palette.border,
        on_close,
    ));
    header = header.child(actions);

    card(palette)
        .flex()
        .flex_col()
        .gap_3()
        .child(header)
        .child(render_team_block(
            "蓝方 (100)",
            &blue_team,
            true,
            &delta_map,
            icon_cache,
            palette,
            on_open_player.clone(),
        ))
        .child(render_team_block(
            "红方 (200)",
            &red_team,
            false,
            &delta_map,
            icon_cache,
            palette,
            on_open_player,
        ))
}

fn render_team_block(
    title: &'static str,
    team: &[&IngestParticipant],
    is_blue: bool,
    delta_map: &HashMap<&str, &ParticipantRatingDelta>,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    palette: Palette,
    on_open_player: StrCb,
) -> Div {
    let won = team.first().is_some_and(|p| p.win);
    let team_kills: i32 = team.iter().map(|p| p.kills).sum();
    let team_dmg: i32 = team.iter().map(|p| p.total_damage_to_champions).sum();
    let accent = if is_blue { palette.accent } else { palette.red };
    let tint = if is_blue {
        palette.blue_team_bg
    } else {
        palette.red_team_bg
    };

    div()
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(tint)
        .overflow_hidden()
        .child(
            div()
                .px_3()
                .py_2()
                .flex()
                .items_center()
                .justify_between()
                .border_b_1()
                .border_color(palette.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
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
                        .text_size(px(11.5))
                        .text_color(palette.text_secondary)
                        .child(format!(
                            "总击杀 {} · 总伤害 {}",
                            team_kills,
                            format_k(team_dmg)
                        )),
                ),
        )
        .children(team.iter().enumerate().map(|(idx, p)| {
            let delta = delta_map.get(p.puuid.as_str()).copied();
            render_participant_row(
                idx,
                is_blue,
                p,
                delta,
                icon_cache,
                palette,
                on_open_player.clone(),
            )
        }))
}

fn render_participant_row(
    idx: usize,
    is_blue: bool,
    p: &IngestParticipant,
    delta: Option<&ParticipantRatingDelta>,
    icon_cache: &HashMap<String, Arc<RenderImage>>,
    palette: Palette,
    on_open_player: StrCb,
) -> Stateful<Div> {
    let champ_img = icon_cache.get(&format!("champ:{}", p.champion_id));
    let s1_img = icon_cache.get(&format!("spell:{}", p.spell1_id));
    let s2_img = icon_cache.get(&format!("spell:{}", p.spell2_id));

    let roster_id = delta.and_then(|d| d.player_id.clone());
    let is_roster = delta.is_some_and(|d| d.is_roster_member);
    let display_label = delta
        .and_then(|d| d.display_name.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if p.tag_line.is_empty() {
                p.game_name.clone()
            } else {
                format!("{}#{}", p.game_name, p.tag_line)
            }
        });
    let cs = p.total_minions_killed + p.neutral_minions_killed;

    let (delta_text, delta_color) = match delta.and_then(|d| d.delta) {
        Some(d) if d > 0 => (format!("+{d}"), palette.green),
        Some(d) if d < 0 => (format!("{d}"), palette.red),
        Some(_) => ("0".to_string(), palette.text_muted),
        None => ("—".to_string(), palette.text_muted),
    };
    let score_transition = match delta.and_then(|d| Some((d.score_before?, d.score_after?))) {
        Some((b, a)) => format!("{b} → {a}"),
        None => String::new(),
    };

    let row_id = (if is_blue { "md-blue" } else { "md-red" }, idx);
    div()
        .id(row_id)
        .px_3()
        .py_2()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .border_t_1()
        .border_color(palette.border)
        .hover(|s| s.bg(palette.bg_hover))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .w(px(230.0))
                .flex_shrink_0()
                .child(asset_icon_slot(
                    champ_img,
                    32.0,
                    6.0,
                    p.champion_id.to_string(),
                    palette,
                ))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(asset_icon_slot(s1_img, 15.0, 3.0, "", palette))
                        .child(asset_icon_slot(s2_img, 15.0, 3.0, "", palette)),
                )
                .child(
                    div()
                        .id((if is_blue { "md-blue-p" } else { "md-red-p" }, idx))
                        .flex()
                        .flex_col()
                        .min_w_0()
                        .when_some(roster_id, |el, pid| {
                            let cb = on_open_player.clone();
                            el.cursor_pointer().on_click(move |_, w, cx| {
                                cb(pid.clone(), w, cx);
                            })
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(if is_roster {
                                            palette.text_primary
                                        } else {
                                            palette.text_muted
                                        })
                                        .child(display_label),
                                )
                                .when(!is_roster, |el| {
                                    el.child(badge_pill(
                                        "路人",
                                        palette.bg_elevated,
                                        palette.text_muted,
                                    ))
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(palette.text_muted)
                                .child(format!("{}#{}", p.game_name, p.tag_line)),
                        ),
                ),
        )
        .child(
            div()
                .w(px(105.0))
                .flex_shrink_0()
                .text_size(px(12.0))
                .text_color(palette.text_primary)
                .child(format!("{}/{}/{}", p.kills, p.deaths, p.assists)),
        )
        .child(
            div()
                .w(px(85.0))
                .flex_shrink_0()
                .text_size(px(11.5))
                .text_color(palette.text_secondary)
                .child(format!("伤害 {}", format_k(p.total_damage_to_champions))),
        )
        .child(
            div()
                .w(px(75.0))
                .flex_shrink_0()
                .text_size(px(11.5))
                .text_color(palette.text_secondary)
                .child(format!("经济 {}", format_k(p.gold_earned))),
        )
        .child(
            div()
                .w(px(55.0))
                .flex_shrink_0()
                .text_size(px(11.5))
                .text_color(palette.text_secondary)
                .child(format!("补刀 {cs}")),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .children(p.items.iter().map(|&item_id| {
                    let img = if item_id > 0 {
                        icon_cache.get(&format!("item:{item_id}"))
                    } else {
                        None
                    };
                    asset_icon_slot(img, 20.0, 4.0, "", palette)
                })),
        )
        .child(
            div()
                .w(px(95.0))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .items_end()
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(delta_color)
                        .child(delta_text),
                )
                .when(!score_transition.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(px(10.5))
                            .text_color(palette.text_muted)
                            .child(score_transition),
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
