//! 独立管理员管理视图：评分规则配置、全量重算、玩家与多账号维护及对局计入覆写。
//!
//! 仅在设置中配置管理员服务器密钥并通过服务端 `GET /api/auth/whoami` 校验后展示。

use crate::state::{AdminAuthStatus, LookupState, RosterState};
use crate::theme::{DensityMetrics, Palette};
use crate::ui::badge_pill_sized;
use crate::views::{action_btn, card, section_title, ActionCb, StrBoolCb, StrCb, StrPairCb};
use gpui::component::input::{Input, InputState};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, px, App, Div, Entity, FontWeight, InteractiveElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window,
};
use std::rc::Rc;
use zhenxin_core::PlayerProfile;

pub type OptBoolCb = Rc<dyn Fn(Option<bool>, &mut Window, &mut App)>;

/// 管理员视图所需输入框实体。
pub struct AdminInputs<'a> {
    pub cfg_min_matches: &'a Entity<InputState>,
    pub cfg_min_duration: &'a Entity<InputState>,
    pub cfg_perf_weight: &'a Entity<InputState>,
    pub cfg_display_base: &'a Entity<InputState>,
    pub cfg_display_scale: &'a Entity<InputState>,
    pub riot_query: &'a Entity<InputState>,
    pub edit_name: &'a Entity<InputState>,
    pub edit_note: &'a Entity<InputState>,
    pub override_platform: &'a Entity<InputState>,
    pub override_game_id: &'a Entity<InputState>,
}

/// 管理员视图交互回调。
pub struct AdminCallbacks {
    pub on_reverify_admin: ActionCb,
    pub on_refresh_roster: ActionCb,
    pub on_recompute: ActionCb,
    pub on_save_config: ActionCb,
    pub on_lookup_riot: ActionCb,
    pub on_select_player: StrCb,
    pub on_update_player: StrCb,
    pub on_bind_account: StrBoolCb,
    pub on_unbind_account: StrPairCb,
    pub on_delete_player: StrPairCb,
    pub on_override_match: OptBoolCb,
}

/// 渲染独立管理员模块视图。
#[allow(clippy::too_many_arguments)]
pub fn render_admin_view(
    admin_auth: &AdminAuthStatus,
    roster: &RosterState,
    selected_player_id: Option<&str>,
    search_keyword: &str,
    lookup: &LookupState,
    lookup_query_matches: bool,
    feedback: Option<(bool, &str)>,
    inputs: AdminInputs<'_>,
    palette: Palette,
    density: DensityMetrics,
    cb: AdminCallbacks,
) -> Div {
    let mut root = div().w_full().flex().flex_col().gap(px(density.gap));

    root = root.child(render_header_bar(admin_auth, roster, palette, density, &cb));

    if let Some((ok, msg)) = feedback {
        let (border, bg, fg) = if ok {
            (palette.green, palette.green_soft, palette.green)
        } else {
            (palette.red, palette.red_soft, palette.red)
        };
        root = root.child(
            card(palette, density)
                .border_color(border)
                .bg(bg)
                .py_3()
                .text_size(px(density.fs_sm))
                .text_color(fg)
                .child(msg.to_string()),
        );
    }

    root = root.child(render_scoring_card(roster, &inputs, palette, density, &cb));
    root = root.child(render_players_card(
        roster,
        selected_player_id,
        search_keyword,
        lookup,
        lookup_query_matches,
        &inputs,
        palette,
        density,
        &cb,
    ));
    root = root.child(render_override_card(&inputs, palette, density, &cb));
    root
}

fn render_header_bar(
    admin_auth: &AdminAuthStatus,
    roster: &RosterState,
    palette: Palette,
    density: DensityMetrics,
    cb: &AdminCallbacks,
) -> Div {
    let on_reverify = cb.on_reverify_admin.clone();
    let on_refresh = cb.on_refresh_roster.clone();
    let on_recompute = cb.on_recompute.clone();
    let badge_fs = (density.fs_xs - 0.5).max(10.0);

    let status_badge = if admin_auth.checking {
        badge_pill_sized("校验中...", palette.amber_soft, palette.amber, badge_fs)
    } else if admin_auth.verified {
        badge_pill_sized(
            "管理员密钥已校验",
            palette.green_soft,
            palette.green,
            badge_fs,
        )
    } else {
        badge_pill_sized("未校验", palette.red_soft, palette.red, badge_fs)
    };

    card(palette, density)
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
                .gap_3()
                .flex_wrap()
                .child(section_title("系统管理", palette, density))
                .child(status_badge)
                .child(badge_pill_sized(
                    format!("{} 名玩家", roster.players.len()),
                    palette.bg_elevated,
                    palette.text_secondary,
                    badge_fs,
                ))
                .child(badge_pill_sized(
                    format!(
                        "有效内战 {} / {} 场",
                        roster.valid_matches, roster.total_matches
                    ),
                    palette.bg_elevated,
                    palette.text_secondary,
                    badge_fs,
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(action_btn(
                    "adm-reverify-btn",
                    "重新校验密钥",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    density,
                    move |w, cx| on_reverify(w, cx),
                ))
                .child(action_btn(
                    "adm-refresh-btn",
                    "刷新名单",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    density,
                    move |w, cx| on_refresh(w, cx),
                ))
                .child(action_btn(
                    "adm-recompute-btn",
                    "手动全量重算",
                    palette.accent,
                    palette.accent_fg,
                    palette.accent_hover,
                    palette.accent,
                    density,
                    move |w, cx| on_recompute(w, cx),
                )),
        )
}

fn render_scoring_card(
    roster: &RosterState,
    inputs: &AdminInputs<'_>,
    palette: Palette,
    density: DensityMetrics,
    cb: &AdminCallbacks,
) -> Div {
    let on_save = cb.on_save_config.clone();
    let on_recompute = cb.on_recompute.clone();
    card(palette, density)
        .flex()
        .flex_col()
        .gap(px(density.gap))
        .child(section_title("评分规则与重算", palette, density))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(cfg_field(
                    "最少名单人数",
                    inputs.cfg_min_matches,
                    88.0,
                    palette,
                    density,
                ))
                .child(cfg_field(
                    "最短时长(秒)",
                    inputs.cfg_min_duration,
                    96.0,
                    palette,
                    density,
                ))
                .child(cfg_field(
                    "表现权重(0~0.3)",
                    inputs.cfg_perf_weight,
                    96.0,
                    palette,
                    density,
                ))
                .child(cfg_field(
                    "展示基准分",
                    inputs.cfg_display_base,
                    88.0,
                    palette,
                    density,
                ))
                .child(cfg_field(
                    "展示比例",
                    inputs.cfg_display_scale,
                    84.0,
                    palette,
                    density,
                ))
                .child(action_btn(
                    "adm-save-cfg-btn",
                    "保存并重算",
                    palette.accent,
                    palette.accent_fg,
                    palette.accent_hover,
                    palette.accent,
                    density,
                    move |w, cx| on_save(w, cx),
                ))
                .child(action_btn(
                    "adm-cfg-recompute-btn",
                    "仅全量重算",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    density,
                    move |w, cx| on_recompute(w, cx),
                )),
        )
        .child(
            div()
                .text_size(px(density.fs_xs))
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

#[allow(clippy::too_many_arguments)]
fn render_players_card(
    roster: &RosterState,
    selected_player_id: Option<&str>,
    search_keyword: &str,
    lookup: &LookupState,
    lookup_query_matches: bool,
    inputs: &AdminInputs<'_>,
    palette: Palette,
    density: DensityMetrics,
    cb: &AdminCallbacks,
) -> Div {
    let on_lookup = cb.on_lookup_riot.clone();
    let badge_fs = (density.fs_xs - 0.5).max(10.0);
    let can_commit_lookup = !lookup.loading && lookup.result.is_some() && lookup_query_matches;
    let kw = search_keyword.trim().to_lowercase();
    let players: Vec<&PlayerProfile> = roster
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

    let mut box_div = card(palette, density)
        .flex()
        .flex_col()
        .gap(px(density.gap))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap_2()
                .child(section_title("玩家与多账号管理", palette, density))
                .child(badge_pill_sized(
                    format!("匹配 {} 人", players.len()),
                    palette.bg_elevated,
                    palette.text_secondary,
                    badge_fs,
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(
                    div()
                        .text_size(px(density.fs_xs))
                        .text_color(palette.text_muted)
                        .child("绑定新账号:"),
                )
                .child(
                    div()
                        .w(px(240.0))
                        .child(Input::new(inputs.riot_query).h(px(density.input_h))),
                )
                .child({
                    let lookup_loading = lookup.loading;
                    action_btn(
                        "adm-lookup-btn",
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
                }),
        );

    if let Some(snap) = &lookup.result {
        let status_prefix = if lookup_query_matches {
            "已定位待绑定账号"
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

    if players.is_empty() {
        return box_div.child(
            div()
                .py_4()
                .text_size(px(density.fs_sm))
                .text_color(palette.text_muted)
                .child("暂无匹配的名单玩家"),
        );
    }

    let list = div()
        .rounded(px(density.radius))
        .border_1()
        .border_color(palette.border)
        .overflow_hidden()
        .children(players.into_iter().enumerate().map(|(idx, p)| {
            let selected = selected_player_id == Some(p.id.as_str());
            render_admin_player_row(
                idx,
                p,
                selected,
                can_commit_lookup,
                inputs,
                palette,
                density,
                cb,
            )
        }));
    box_div.child(list)
}

#[allow(clippy::too_many_arguments)]
fn render_admin_player_row(
    idx: usize,
    p: &PlayerProfile,
    selected: bool,
    can_commit_lookup: bool,
    inputs: &AdminInputs<'_>,
    palette: Palette,
    density: DensityMetrics,
    cb: &AdminCallbacks,
) -> Div {
    let pid_sel = p.id.clone();
    let on_sel = cb.on_select_player.clone();
    let badge_fs = (density.fs_xs - 0.5).max(10.0);

    let header = div()
        .id(("adm-player-row", idx))
        .px_3()
        .py(px(density.row_py))
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .cursor_pointer()
        .bg(if selected {
            palette.accent_soft
        } else {
            palette.bg_card
        })
        .hover(|s| s.bg(palette.bg_hover))
        .on_click(move |_, w, cx| on_sel(pid_sel.clone(), w, cx))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .min_w_0()
                .child(
                    div()
                        .text_size(px(density.fs_sm))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child(p.display_name.clone()),
                )
                .when(!p.note.is_empty(), |el| {
                    el.child(badge_pill_sized(
                        p.note.clone(),
                        palette.bg_elevated,
                        palette.text_muted,
                        badge_fs,
                    ))
                })
                .child(badge_pill_sized(
                    format!("{} 账号", p.accounts.len()),
                    palette.bg_elevated,
                    palette.text_secondary,
                    badge_fs,
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .text_size(px(density.fs_sm))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.accent)
                        .child(format!("{} 分", p.rating.display_score)),
                )
                .child(
                    div()
                        .text_size(px(density.fs_xs))
                        .text_color(palette.text_muted)
                        .child(if selected { "收起" } else { "管理" }),
                ),
        );

    let mut container = div()
        .border_t_1()
        .border_color(palette.border)
        .child(header);
    if !selected {
        return container;
    }

    let pid_update = p.id.clone();
    let on_update = cb.on_update_player.clone();
    let pid_bind_main = p.id.clone();
    let on_bind_main = cb.on_bind_account.clone();
    let pid_bind_sub = p.id.clone();
    let on_bind_sub = cb.on_bind_account.clone();
    let pid_del = p.id.clone();
    let pname_del = p.display_name.clone();
    let on_del = cb.on_delete_player.clone();

    let mut detail = div()
        .px_3()
        .py_3()
        .bg(palette.bg_elevated)
        .border_t_1()
        .border_color(palette.border)
        .flex()
        .flex_col()
        .gap(px(density.gap))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(cfg_field(
                    "显示名",
                    inputs.edit_name,
                    160.0,
                    palette,
                    density,
                ))
                .child(cfg_field("备注", inputs.edit_note, 180.0, palette, density))
                .child(action_btn(
                    ("adm-save-player", idx),
                    "保存信息",
                    palette.accent,
                    palette.accent_fg,
                    palette.accent_hover,
                    palette.accent,
                    density,
                    move |w, cx| on_update(pid_update.clone(), w, cx),
                )),
        );

    if !p.accounts.is_empty() {
        let accounts = div()
            .flex()
            .flex_col()
            .gap_1()
            .children(p.accounts.iter().enumerate().map(|(ai, acc)| {
                let puuid_unb = acc.puuid.clone();
                let pid_unb = p.id.clone();
                let on_unb = cb.on_unbind_account.clone();
                div()
                    .px_2()
                    .py(px(if density.is_compact { 4.0 } else { 6.0 }))
                    .rounded(px(density.radius))
                    .bg(palette.bg_card)
                    .border_1()
                    .border_color(palette.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .flex_wrap()
                            .min_w_0()
                            .child(badge_pill_sized(
                                if acc.is_primary { "主号" } else { "小号" },
                                if acc.is_primary {
                                    palette.accent_soft
                                } else {
                                    palette.bg_elevated
                                },
                                if acc.is_primary {
                                    palette.accent
                                } else {
                                    palette.text_secondary
                                },
                                badge_fs,
                            ))
                            .child(
                                div()
                                    .text_size(px(density.fs_sm))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.text_primary)
                                    .child(format!("{}#{}", acc.game_name, acc.tag_line)),
                            )
                            .child(
                                div()
                                    .text_size(px(density.fs_xs))
                                    .text_color(palette.text_muted)
                                    .child(acc.platform_id.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(density.fs_xs))
                                    .text_color(palette.text_muted)
                                    .child(acc.puuid.clone()),
                            ),
                    )
                    .child(action_btn(
                        ("adm-unbind", idx * 100 + ai),
                        "解绑",
                        palette.red_soft,
                        palette.red,
                        palette.bg_hover,
                        palette.red,
                        density,
                        move |w, cx| on_unb(puuid_unb.clone(), pid_unb.clone(), w, cx),
                    ))
            }));
        detail = detail.child(accounts);
    }

    detail = detail.child(
        div()
            .flex()
            .items_center()
            .gap_2()
            .flex_wrap()
            .child(action_btn(
                ("adm-bind-main", idx),
                "绑定查找到的账号（设主号）",
                if can_commit_lookup {
                    palette.accent_soft
                } else {
                    palette.bg_elevated
                },
                if can_commit_lookup {
                    palette.accent
                } else {
                    palette.text_muted
                },
                if can_commit_lookup {
                    palette.bg_hover
                } else {
                    palette.bg_elevated
                },
                if can_commit_lookup {
                    palette.accent
                } else {
                    palette.border
                },
                density,
                move |w, cx| on_bind_main(pid_bind_main.clone(), true, w, cx),
            ))
            .child(action_btn(
                ("adm-bind-sub", idx),
                "绑定查找到的账号（小号）",
                palette.bg_elevated,
                if can_commit_lookup {
                    palette.text_secondary
                } else {
                    palette.text_muted
                },
                if can_commit_lookup {
                    palette.bg_hover
                } else {
                    palette.bg_elevated
                },
                palette.border,
                density,
                move |w, cx| on_bind_sub(pid_bind_sub.clone(), false, w, cx),
            ))
            .child(action_btn(
                ("adm-del-player", idx),
                "删除玩家",
                palette.red_soft,
                palette.red,
                palette.bg_hover,
                palette.red,
                density,
                move |w, cx| on_del(pid_del.clone(), pname_del.clone(), w, cx),
            )),
    );

    container = container.child(detail);
    container
}

fn render_override_card(
    inputs: &AdminInputs<'_>,
    palette: Palette,
    density: DensityMetrics,
    cb: &AdminCallbacks,
) -> Div {
    let on_inc = cb.on_override_match.clone();
    let on_exc = cb.on_override_match.clone();
    let on_auto = cb.on_override_match.clone();

    card(palette, density)
        .flex()
        .flex_col()
        .gap(px(density.gap))
        .child(section_title("对局计入覆写", palette, density))
        .child(
            div()
                .text_size(px(density.fs_xs))
                .text_color(palette.text_muted)
                .child(
                    "可在此按大区与对局 ID 覆写计入状态，或在「战绩」页展开对局详情后直接操作。",
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .child(cfg_field(
                    "大区",
                    inputs.override_platform,
                    110.0,
                    palette,
                    density,
                ))
                .child(cfg_field(
                    "对局 ID",
                    inputs.override_game_id,
                    180.0,
                    palette,
                    density,
                ))
                .child(action_btn(
                    "adm-ov-include",
                    "强制计入",
                    palette.green_soft,
                    palette.green,
                    palette.bg_hover,
                    palette.green,
                    density,
                    move |w, cx| on_inc(Some(true), w, cx),
                ))
                .child(action_btn(
                    "adm-ov-exclude",
                    "强制排除",
                    palette.red_soft,
                    palette.red,
                    palette.bg_hover,
                    palette.red,
                    density,
                    move |w, cx| on_exc(Some(false), w, cx),
                ))
                .child(action_btn(
                    "adm-ov-auto",
                    "恢复自动",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    density,
                    move |w, cx| on_auto(None, w, cx),
                )),
        )
}

fn cfg_field(
    label: &'static str,
    input: &Entity<InputState>,
    width_px: f32,
    palette: Palette,
    density: DensityMetrics,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1()
        .child(
            div()
                .text_size(px(density.fs_xs))
                .text_color(palette.text_muted)
                .child(label),
        )
        .child(
            div()
                .w(px(width_px))
                .child(Input::new(input).h(px(density.input_h))),
        )
}
