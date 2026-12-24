//! 名单排行榜视图：展示评分榜单、多账号绑定/解绑、一键全名单同步、
//! 管理员新增玩家（支持 LCU `name#tag` 查找）及评分参数配置/全量重算。

use crate::state::{RosterState, SummonerSnapshot};
use crate::theme::Palette;
use crate::ui::{badge_pill, confidence_badge};
use crate::views::{action_btn, card, section_title, ActionCb, StrBoolCb, StrCb, StrPairCb};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    div, px, Div, Entity, FontWeight, InteractiveElement as _, ParentElement as _, Styled as _,
};
use zhenxin_core::PlayerProfile;

/// 名单榜视图所需的输入控件实体。
pub struct RosterInputs<'a> {
    pub add_display_name: &'a Entity<InputState>,
    pub add_note: &'a Entity<InputState>,
    pub add_riot_query: &'a Entity<InputState>,
    pub cfg_min_matches: &'a Entity<InputState>,
    pub cfg_min_duration: &'a Entity<InputState>,
    pub cfg_perf_weight: &'a Entity<InputState>,
    pub cfg_display_base: &'a Entity<InputState>,
    pub cfg_display_scale: &'a Entity<InputState>,
}

/// 名单榜视图交互回调。
pub struct RosterCallbacks {
    pub on_open_record: StrCb,
    pub on_toggle_expand: StrCb,
    pub on_sync_roster: ActionCb,
    pub on_refresh: ActionCb,
    pub on_lookup_riot: ActionCb,
    pub on_create_player: ActionCb,
    pub on_bind_to_selected: StrBoolCb,
    pub on_unbind_account: StrPairCb,
    pub on_delete_player: StrPairCb,
    pub on_save_config: ActionCb,
    pub on_recompute: ActionCb,
}

/// 渲染名单排行榜与管理面板。
#[allow(clippy::too_many_arguments)]
pub fn render_roster_view(
    roster: &RosterState,
    expanded_player_id: Option<&str>,
    search_keyword: &str,
    lookup_result: Option<&SummonerSnapshot>,
    lookup_error: Option<&str>,
    is_admin: bool,
    sync_running: bool,
    inputs: RosterInputs<'_>,
    palette: Palette,
    cb: RosterCallbacks,
) -> Div {
    let mut sorted: Vec<&PlayerProfile> = roster
        .players
        .iter()
        .filter(|p| {
            let kw = search_keyword.trim().to_lowercase();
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
    sorted.sort_by(|a, b| {
        b.rating
            .display_score
            .cmp(&a.rating.display_score)
            .then_with(|| b.rating.games_count.cmp(&a.rating.games_count))
            .then_with(|| a.display_name.cmp(&b.display_name))
    });

    let on_sync = cb.on_sync_roster.clone();
    let on_refresh = cb.on_refresh.clone();
    let toolbar = card(palette)
        .py_3()
        .flex()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .flex_wrap()
                .child(section_title("名单排行榜", palette))
                .child(badge_pill(
                    format!("{} 人", roster.players.len()),
                    palette.accent_soft,
                    palette.accent,
                ))
                .child(badge_pill(
                    format!(
                        "有效内战 {} / {} 场",
                        roster.valid_matches, roster.total_matches
                    ),
                    palette.bg_elevated,
                    palette.text_secondary,
                ))
                .when(roster.from_offline_cache, |el| {
                    el.child(badge_pill("离线缓存", palette.amber_soft, palette.amber))
                }),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(action_btn(
                    "ros-refresh-btn",
                    "刷新",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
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
                    move |w, cx| {
                        if !sync_running {
                            on_sync(w, cx);
                        }
                    },
                )),
        );

    let mut root = div().w_full().flex().flex_col().gap_4().child(toolbar);

    if let Some(err) = &roster.error {
        root = root.child(
            card(palette)
                .border_color(palette.red)
                .bg(palette.red_soft)
                .text_size(px(12.5))
                .text_color(palette.red)
                .child(err.clone()),
        );
    }

    // 排行榜表体
    let list_card = if sorted.is_empty() {
        card(palette)
            .py_8()
            .flex()
            .justify_center()
            .text_size(px(12.5))
            .text_color(palette.text_muted)
            .child(if roster.loading {
                "正在加载名单..."
            } else {
                "暂无匹配的名单玩家"
            })
    } else {
        let header = div()
            .px_3()
            .py_2()
            .flex()
            .items_center()
            .gap_3()
            .text_size(px(11.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(palette.text_muted)
            .border_b_1()
            .border_color(palette.border)
            .child(div().w(px(36.0)).child("#"))
            .child(div().flex_1().child("玩家 / 绑定账号"))
            .child(div().w(px(68.0)).child("评分"))
            .child(div().w(px(74.0)).child("置信度"))
            .child(div().w(px(86.0)).child("战绩"))
            .child(div().w(px(62.0)).child("胜率"))
            .child(div().w(px(58.0)).child("KDA"))
            .child(div().w(px(58.0)).child("上局"))
            .child(div().w(px(120.0)).child("操作"));

        card(palette)
            .p_0()
            .overflow_hidden()
            .child(header)
            .children(sorted.iter().enumerate().map(|(idx, p)| {
                let expanded = expanded_player_id == Some(p.id.as_str());
                render_player_row(idx, p, expanded, is_admin, palette, &cb)
            }))
    };
    root = root.child(list_card);

    // 管理员区域：新增玩家 / 绑定小号 & 评分规则配置
    if is_admin {
        root = root.child(render_admin_add_panel(
            lookup_result,
            lookup_error,
            inputs.add_display_name,
            inputs.add_note,
            inputs.add_riot_query,
            palette,
            &cb,
        ));
        root = root.child(render_admin_config_panel(
            roster,
            inputs.cfg_min_matches,
            inputs.cfg_min_duration,
            inputs.cfg_perf_weight,
            inputs.cfg_display_base,
            inputs.cfg_display_scale,
            palette,
            &cb,
        ));
    }
    root
}

fn render_player_row(
    idx: usize,
    p: &PlayerProfile,
    expanded: bool,
    is_admin: bool,
    palette: Palette,
    cb: &RosterCallbacks,
) -> Div {
    let (conf_label, conf_color) = confidence_badge(p.rating.confidence, palette);
    let win_rate = p.stats.win_rate * 100.0;
    let (delta_text, delta_color) = if p.rating.last_delta > 0 {
        (format!("+{}", p.rating.last_delta), palette.green)
    } else if p.rating.last_delta < 0 {
        (p.rating.last_delta.to_string(), palette.red)
    } else {
        ("—".to_string(), palette.text_muted)
    };

    let pid_open = p.id.clone();
    let on_open = cb.on_open_record.clone();
    let pid_exp = p.id.clone();
    let on_exp = cb.on_toggle_expand.clone();

    let row = div()
        .px_3()
        .py_2()
        .flex()
        .items_center()
        .gap_3()
        .border_t_1()
        .border_color(palette.border)
        .hover(|s| s.bg(palette.bg_hover))
        .child(
            div()
                .w(px(36.0))
                .text_size(px(12.0))
                .text_color(palette.text_muted)
                .child((idx + 1).to_string()),
        )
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
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child(p.display_name.clone()),
                        )
                        .when(!p.note.is_empty(), |el| {
                            el.child(badge_pill(
                                p.note.clone(),
                                palette.bg_elevated,
                                palette.text_muted,
                            ))
                        })
                        .child(badge_pill(
                            format!("{} 账号", p.accounts.len()),
                            palette.bg_elevated,
                            palette.text_secondary,
                        )),
                )
                .child(
                    div()
                        .text_size(px(11.0))
                        .text_color(palette.text_muted)
                        .child(format!("μ {:.2} · σ {:.2}", p.rating.mu, p.rating.sigma)),
                ),
        )
        .child(
            div()
                .w(px(68.0))
                .text_size(px(14.0))
                .font_weight(FontWeight::BOLD)
                .text_color(palette.accent)
                .child(p.rating.display_score.to_string()),
        )
        .child(
            div()
                .w(px(74.0))
                .child(badge_pill(conf_label, palette.bg_elevated, conf_color)),
        )
        .child(
            div()
                .w(px(86.0))
                .text_size(px(12.0))
                .text_color(palette.text_primary)
                .child(format!("{}W {}L", p.rating.wins, p.rating.losses)),
        )
        .child(
            div()
                .w(px(62.0))
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .child(format!("{win_rate:.1}%")),
        )
        .child(
            div()
                .w(px(58.0))
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .child(format!("{:.2}", p.stats.kda)),
        )
        .child(
            div()
                .w(px(58.0))
                .text_size(px(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(delta_color)
                .child(delta_text),
        )
        .child(
            div()
                .w(px(120.0))
                .flex()
                .items_center()
                .gap_1()
                .child(action_btn(
                    ("ros-rec", idx),
                    "战绩",
                    palette.accent_soft,
                    palette.accent,
                    palette.bg_hover,
                    palette.accent,
                    move |w, cx| on_open(pid_open.clone(), w, cx),
                ))
                .child(action_btn(
                    ("ros-exp", idx),
                    if expanded { "收起" } else { "账号" },
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    move |w, cx| on_exp(pid_exp.clone(), w, cx),
                )),
        );

    let mut container = div().flex().flex_col().child(row);
    if expanded {
        let pid_del = p.id.clone();
        let pname_del = p.display_name.clone();
        let on_del = cb.on_delete_player.clone();
        let pid_bind = p.id.clone();
        let on_bind = cb.on_bind_to_selected.clone();

        let mut detail = div()
            .px_4()
            .py_3()
            .bg(palette.bg_elevated)
            .border_t_1()
            .border_color(palette.border)
            .flex()
            .flex_col()
            .gap_2()
            .children(p.accounts.iter().enumerate().map(|(ai, acc)| {
                let puuid_unb = acc.puuid.clone();
                let pid_unb = p.id.clone();
                let on_unb = cb.on_unbind_account.clone();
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
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(badge_pill(
                                if acc.is_primary { "主号" } else { "小号" },
                                palette.accent_soft,
                                palette.accent,
                            ))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(palette.text_primary)
                                    .child(label),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(palette.text_muted)
                                    .child(acc.platform_id.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(palette.text_muted)
                                    .child(acc.puuid.clone()),
                            ),
                    )
                    .when(is_admin, |el| {
                        el.child(action_btn(
                            ("ros-unb", idx * 100 + ai),
                            "解绑",
                            palette.red_soft,
                            palette.red,
                            palette.bg_hover,
                            palette.red,
                            move |w, cx| on_unb(puuid_unb.clone(), pid_unb.clone(), w, cx),
                        ))
                    })
            }));

        if is_admin {
            let mut ops = div().flex().items_center().gap_2().pt_1();
            ops = ops.child(action_btn(
                ("ros-bind-main", idx),
                "绑定当前查找到的账号（设主号）",
                palette.accent_soft,
                palette.accent,
                palette.bg_hover,
                palette.accent,
                move |w, cx| on_bind(pid_bind.clone(), true, w, cx),
            ));
            let pid_bind_sub = p.id.clone();
            let on_bind_sub = cb.on_bind_to_selected.clone();
            ops = ops.child(action_btn(
                ("ros-bind-sub", idx),
                "绑定当前查找到的账号（小号）",
                palette.bg_elevated,
                palette.text_secondary,
                palette.bg_hover,
                palette.border,
                move |w, cx| on_bind_sub(pid_bind_sub.clone(), false, w, cx),
            ));
            ops = ops.child(action_btn(
                ("ros-del", idx),
                "删除玩家",
                palette.red_soft,
                palette.red,
                palette.bg_hover,
                palette.red,
                move |w, cx| on_del(pid_del.clone(), pname_del.clone(), w, cx),
            ));
            detail = detail.child(ops);
        }
        container = container.child(detail);
    }
    container
}

fn render_admin_add_panel(
    lookup_result: Option<&SummonerSnapshot>,
    lookup_error: Option<&str>,
    display_name: &Entity<InputState>,
    note: &Entity<InputState>,
    riot_query: &Entity<InputState>,
    palette: Palette,
    cb: &RosterCallbacks,
) -> Div {
    let on_lookup = cb.on_lookup_riot.clone();
    let on_create = cb.on_create_player.clone();
    let mut box_div = card(palette)
        .flex()
        .flex_col()
        .gap_3()
        .child(section_title("管理员 · 新增玩家 / 查找账号", palette))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .w(px(160.0))
                        .child(Input::new(display_name).h(px(28.0))),
                )
                .child(div().w(px(160.0)).child(Input::new(note).h(px(28.0))))
                .child(div().w(px(220.0)).child(Input::new(riot_query).h(px(28.0))))
                .child(action_btn(
                    "ros-lookup-btn",
                    "LCU 查找",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    move |w, cx| on_lookup(w, cx),
                ))
                .child(action_btn(
                    "ros-create-btn",
                    "新增并绑定",
                    palette.accent,
                    palette.accent_fg,
                    palette.accent_hover,
                    palette.accent,
                    move |w, cx| on_create(w, cx),
                )),
        );
    if let Some(snap) = lookup_result {
        box_div = box_div.child(div().text_size(px(11.5)).text_color(palette.green).child(
            format!("已定位账号: {} · PUUID {}", snap.full_name(), snap.puuid),
        ));
    }
    if let Some(err) = lookup_error {
        box_div = box_div.child(
            div()
                .text_size(px(11.5))
                .text_color(palette.red)
                .child(err.to_string()),
        );
    }
    box_div
}

#[allow(clippy::too_many_arguments)]
fn render_admin_config_panel(
    roster: &RosterState,
    min_matches: &Entity<InputState>,
    min_duration: &Entity<InputState>,
    perf_weight: &Entity<InputState>,
    display_base: &Entity<InputState>,
    display_scale: &Entity<InputState>,
    palette: Palette,
    cb: &RosterCallbacks,
) -> Div {
    let on_save = cb.on_save_config.clone();
    let on_recompute = cb.on_recompute.clone();
    card(palette)
        .flex()
        .flex_col()
        .gap_3()
        .child(section_title("管理员 · 评分规则与重算", palette))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(cfg_field("最少名单人数", min_matches, 90.0, palette))
                .child(cfg_field("最短时长(秒)", min_duration, 100.0, palette))
                .child(cfg_field("表现权重(0~0.3)", perf_weight, 105.0, palette))
                .child(cfg_field("展示基准分", display_base, 95.0, palette))
                .child(cfg_field("展示比例", display_scale, 90.0, palette))
                .child(action_btn(
                    "ros-save-cfg-btn",
                    "保存并重算",
                    palette.accent,
                    palette.accent_fg,
                    palette.accent_hover,
                    palette.accent,
                    move |w, cx| on_save(w, cx),
                ))
                .child(action_btn(
                    "ros-recompute-btn",
                    "手动全量重算",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    move |w, cx| on_recompute(w, cx),
                )),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .child(format!(
                    "当前生效: minRosterMatches={} · minDurationSecs={} · perfWeight={} · displayBase={} · displayScale={} · tau={}",
                    roster.config.min_roster_matches,
                    roster.config.min_duration_secs,
                    roster.config.perf_weight,
                    roster.config.display_base,
                    roster.config.display_scale,
                    roster.config.tau
                )),
        )
}

fn cfg_field(
    label: &'static str,
    input: &Entity<InputState>,
    width_px: f32,
    palette: Palette,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(
            div()
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child(label),
        )
        .child(div().w(px(width_px)).child(Input::new(input).h(px(28.0))))
}
