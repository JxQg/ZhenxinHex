//! 房间识别与房间分队视图（左-右分屏 5v5 战术沙盘）。
//!
//! 左侧为模式成员池（支持锁蓝/锁红、同队/拆开约束、±25 临时改分与新面孔快捷录入），
//! 右侧为 5v5 蓝红对称阵营沙盘、预测胜率天平条、多方案切换与约束标签区。

use crate::state::{RoomMode, RoomViewState};
use crate::theme::{DensityMetrics, Palette};
use crate::ui::{badge_pill_sized, confidence_badge};
use crate::views::{
    action_btn, card, section_title, ActionCb, BoolUsizeCb, I32Cb, StrBoolCb, StrCb, StrI32Cb,
    StrI8Cb, UsizeCb,
};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, px, relative, App, Div, ElementId, FontWeight, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window,
};
use std::collections::HashSet;
use std::rc::Rc;
use zhenxin_core::{PlayerProfile, ResolvedLobbyMember, TeamPlan, TeamSummary};

type RoomModeCb = Rc<dyn Fn(RoomMode, &mut Window, &mut App)>;
type QuickAddCb = Rc<dyn Fn(ResolvedLobbyMember, &mut Window, &mut App)>;

/// 分组视图回调集合。
pub struct RoomCallbacks {
    pub on_switch_mode: RoomModeCb,
    pub on_refresh_live: ActionCb,
    pub on_toggle_offline_player: StrCb,
    pub on_clear_offline: ActionCb,
    pub on_toggle_lock: StrI8Cb,           // 1=锁蓝, -1=锁红, 0=解锁
    pub on_pick_pair: StrBoolCb,           // true=同队, false=拆开
    pub on_remove_constraint: BoolUsizeCb, // true=same_team
    pub on_clear_constraints: ActionCb,
    pub on_nudge_score: StrI32Cb,
    pub on_reset_score: StrCb,
    pub on_quick_add_roster: QuickAddCb,
    pub on_compute: ActionCb,
    pub on_cycle_plan: I32Cb,
    pub on_select_plan: UsizeCb,
    pub on_copy_plan: ActionCb,
}

/// 渲染左-右分屏 5v5 房间分队战术沙盘。
#[allow(clippy::too_many_arguments)]
pub fn render_room_view(
    state: &RoomViewState,
    roster: &[PlayerProfile],
    display_base: i32,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    palette: Palette,
    density: DensityMetrics,
    cb: RoomCallbacks,
) -> Div {
    let members = state.active_members(roster, display_base);
    let mut root = div().w_full().flex().flex_col().gap(px(density.gap));
    let badge_fs = (density.fs_xs - 0.5).max(10.0);

    let on_live = cb.on_switch_mode.clone();
    let on_off = cb.on_switch_mode.clone();
    let on_refresh = cb.on_refresh_live.clone();
    let on_clear_c = cb.on_clear_constraints.clone();
    let on_compute = cb.on_compute.clone();
    let on_copy = cb.on_copy_plan.clone();
    let has_constraints = !state.constraints.locked_blue.is_empty()
        || !state.constraints.locked_red.is_empty()
        || !state.constraints.same_team.is_empty()
        || !state.constraints.split_pairs.is_empty();

    let mode_bar = card(palette, density)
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
                .gap_2()
                .flex_wrap()
                .child(section_title("房间分队", palette, density))
                .child(mode_chip(
                    "room-mode-live",
                    "实时房间",
                    state.mode == RoomMode::Live,
                    state.in_custom_lobby,
                    palette,
                    density,
                    move |w, cx| on_live(RoomMode::Live, w, cx),
                ))
                .child(mode_chip(
                    "room-mode-offline",
                    "离线选人",
                    state.mode == RoomMode::Offline,
                    false,
                    palette,
                    density,
                    move |w, cx| on_off(RoomMode::Offline, w, cx),
                ))
                .child(badge_pill_sized(
                    format!("当前 {} 人", members.len()),
                    palette.bg_elevated,
                    palette.text_secondary,
                    badge_fs,
                ))
                .when(
                    state.mode == RoomMode::Live && state.in_custom_lobby,
                    |el| {
                        el.child(badge_pill_sized(
                            "已连接房间",
                            palette.green_soft,
                            palette.green,
                            badge_fs,
                        ))
                    },
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .flex_wrap()
                .when(state.mode == RoomMode::Live, |el| {
                    el.child(action_btn(
                        "room-refresh-live",
                        if state.resolving {
                            "识别中..."
                        } else {
                            "立即识别"
                        },
                        palette.bg_elevated,
                        palette.text_secondary,
                        palette.bg_hover,
                        palette.border,
                        density,
                        move |w, cx| on_refresh(w, cx),
                    ))
                })
                .when(has_constraints, |el| {
                    el.child(action_btn(
                        "room-clear-top",
                        "重置约束",
                        palette.bg_elevated,
                        palette.text_secondary,
                        palette.bg_hover,
                        palette.border,
                        density,
                        move |w, cx| on_clear_c(w, cx),
                    ))
                })
                .child(action_btn(
                    "room-compute-btn",
                    "计算分队方案",
                    palette.accent,
                    palette.accent_fg,
                    palette.accent_hover,
                    palette.accent,
                    density,
                    move |w, cx| on_compute(w, cx),
                ))
                .when(!state.plans.is_empty(), |el| {
                    el.child(action_btn(
                        "room-copy-top",
                        "复制方案",
                        palette.bg_elevated,
                        palette.text_primary,
                        palette.bg_hover,
                        palette.border,
                        density,
                        move |w, cx| on_copy(w, cx),
                    ))
                }),
        );
    root = root.child(mode_bar);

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
    if let Some(msg) = &state.notice {
        root = root.child(
            card(palette, density)
                .border_color(palette.green)
                .bg(palette.green_soft)
                .py_2()
                .text_size(px(density.fs_sm))
                .text_color(palette.green)
                .child(msg.clone()),
        );
    }

    if state.mode == RoomMode::Offline {
        root = root.child(render_offline_picker(state, roster, palette, density, &cb));
    }

    let split = div()
        .w_full()
        .flex()
        .items_start()
        .gap(px(density.gap))
        .flex_wrap()
        .child(render_pool_panel(
            state,
            &members,
            can_add_member,
            enrolling_puuids,
            palette,
            density,
            &cb,
        ))
        .child(render_sandbox_panel(state, &members, palette, density, &cb));

    root.child(split)
}

fn mode_chip(
    id: &'static str,
    label: &'static str,
    active: bool,
    show_dot: bool,
    palette: Palette,
    density: DensityMetrics,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px(px(10.0))
        .py(px(if density.is_compact { 4.0 } else { 5.0 }))
        .rounded(px(density.radius))
        .text_size(px(density.fs_xs))
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(5.0))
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
        .on_click(move |_, w, cx| on_click(w, cx))
        .when(show_dot, |el| {
            el.child(
                div()
                    .w(px(6.0))
                    .h(px(6.0))
                    .rounded(px(3.0))
                    .bg(palette.green),
            )
        })
        .child(label)
}

fn render_offline_picker(
    state: &RoomViewState,
    roster: &[PlayerProfile],
    palette: Palette,
    density: DensityMetrics,
    cb: &RoomCallbacks,
) -> Div {
    let selected: HashSet<&str> = state
        .selected_offline_ids
        .iter()
        .map(String::as_str)
        .collect();
    let on_clear = cb.on_clear_offline.clone();
    card(palette, density)
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(section_title(
                    "离线名单选人（勾选 2–10 名偶数人数）",
                    palette,
                    density,
                ))
                .child(action_btn(
                    "room-off-clear",
                    "清空选择",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    density,
                    move |w, cx| on_clear(w, cx),
                )),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap_2()
                .children(roster.iter().enumerate().map(|(i, p)| {
                    let is_sel = selected.contains(p.id.as_str());
                    let pid = p.id.clone();
                    let on_toggle = cb.on_toggle_offline_player.clone();
                    div()
                        .id(("room-off-p", i))
                        .px(px(9.0))
                        .py(px(if density.is_compact { 4.0 } else { 5.0 }))
                        .rounded(px(density.radius))
                        .text_size(px(density.fs_xs))
                        .cursor_pointer()
                        .bg(if is_sel {
                            palette.accent_soft
                        } else {
                            palette.bg_elevated
                        })
                        .text_color(if is_sel {
                            palette.accent
                        } else {
                            palette.text_secondary
                        })
                        .border_1()
                        .border_color(if is_sel {
                            palette.accent
                        } else {
                            palette.border
                        })
                        .hover(|s| s.bg(palette.bg_hover))
                        .on_click(move |_, w, cx| on_toggle(pid.clone(), w, cx))
                        .child(format!("{} ({})", p.display_name, p.rating.display_score))
                })),
        )
}

fn render_pool_panel(
    state: &RoomViewState,
    members: &[ResolvedLobbyMember],
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    palette: Palette,
    density: DensityMetrics,
    cb: &RoomCallbacks,
) -> Div {
    let header = div()
        .px_3()
        .py(px(if density.is_compact { 7.0 } else { 10.0 }))
        .bg(palette.bg_elevated)
        .border_b_1()
        .border_color(palette.border)
        .flex()
        .items_center()
        .justify_between()
        .text_size(px(density.fs_sm))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(palette.text_primary)
                .child("成员池（锁边 / 约束 / 改分）"),
        )
        .child(
            div()
                .text_size(px(density.fs_xs))
                .text_color(palette.text_muted)
                .child(format!("{} 人", members.len())),
        );

    let body = if members.is_empty() {
        let tip = if state.mode == RoomMode::Live {
            "进入 LOL 自定义房间后会自动识别成员，或切换「离线选人」。"
        } else {
            "请在上方勾选需要参与分队的名单成员。"
        };
        div()
            .p_4()
            .text_size(px(density.fs_sm))
            .text_color(palette.text_muted)
            .child(tip)
    } else {
        div()
            .flex()
            .flex_col()
            .children(members.iter().enumerate().map(|(i, m)| {
                render_pool_row(
                    i,
                    state,
                    m,
                    can_add_member,
                    enrolling_puuids,
                    palette,
                    density,
                    cb,
                )
            }))
    };

    card(palette, density)
        .p_0()
        .overflow_hidden()
        .w(px(if density.is_compact { 320.0 } else { 344.0 }))
        .flex_shrink_0()
        .child(header)
        .child(body)
}

#[allow(clippy::too_many_arguments)]
fn render_pool_row(
    idx: usize,
    state: &RoomViewState,
    m: &ResolvedLobbyMember,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    palette: Palette,
    density: DensityMetrics,
    cb: &RoomCallbacks,
) -> Div {
    let key = RoomViewState::member_key(m);
    let eff_score = state.effective_score(m);
    let overridden = state.score_overrides.contains_key(&key);
    let (conf_label, conf_color) = confidence_badge(m.confidence, palette);
    let is_blue = state.constraints.locked_blue.contains(&key);
    let is_red = state.constraints.locked_red.contains(&key);
    let is_pending = state.pending_pair_member.as_deref() == Some(key.as_str());
    let badge_fs = (density.fs_xs - 0.5).max(10.0);

    let k_b = key.clone();
    let k_r = key.clone();
    let k_same = key.clone();
    let k_split = key.clone();
    let k_minus = key.clone();
    let k_plus = key.clone();
    let k_reset = key.clone();
    let on_lock_b = cb.on_toggle_lock.clone();
    let on_lock_r = cb.on_toggle_lock.clone();
    let on_pair_same = cb.on_pick_pair.clone();
    let on_pair_split = cb.on_pick_pair.clone();
    let on_nudge_m = cb.on_nudge_score.clone();
    let on_nudge_p = cb.on_nudge_score.clone();
    let on_reset = cb.on_reset_score.clone();
    let member_clone = m.clone();
    let on_add = cb.on_quick_add_roster.clone();

    div()
        .px(px(10.0))
        .py(px(7.0))
        .when(idx > 0, |el| el.border_t_1().border_color(palette.border))
        .bg(if is_pending {
            palette.amber_soft
        } else {
            palette.bg_card
        })
        .flex()
        .flex_col()
        .gap(px(5.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .child(
                            div()
                                .text_size(px(density.fs_sm))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .truncate()
                                .child(m.display_name.clone()),
                        )
                        .when(!m.is_roster_member, |el| {
                            el.child(badge_pill_sized(
                                "新面孔",
                                palette.amber_soft,
                                palette.amber,
                                badge_fs,
                            ))
                        })
                        .when(m.is_roster_member, |el| {
                            el.child(badge_pill_sized(
                                conf_label,
                                palette.bg_elevated,
                                conf_color,
                                badge_fs,
                            ))
                        })
                        .when(overridden, |el| {
                            el.child(badge_pill_sized(
                                "手改",
                                palette.accent_soft,
                                palette.accent,
                                badge_fs,
                            ))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .flex_shrink_0()
                        .child(mini_btn(
                            ("rm-lock-b", idx),
                            "蓝",
                            is_blue,
                            palette.blue_soft,
                            palette.blue,
                            palette,
                            density,
                            move |w, cx| on_lock_b(k_b.clone(), if is_blue { 0 } else { 1 }, w, cx),
                        ))
                        .child(mini_btn(
                            ("rm-lock-r", idx),
                            "红",
                            is_red,
                            palette.red_soft,
                            palette.red,
                            palette,
                            density,
                            move |w, cx| on_lock_r(k_r.clone(), if is_red { 0 } else { -1 }, w, cx),
                        )),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(mini_btn(
                            ("rm-sc-m", idx),
                            "-25",
                            false,
                            palette.bg_elevated,
                            palette.text_secondary,
                            palette,
                            density,
                            move |w, cx| on_nudge_m(k_minus.clone(), -25, w, cx),
                        ))
                        .child(
                            div()
                                .w(px(38.0))
                                .flex()
                                .justify_center()
                                .text_size(px(density.fs_xs))
                                .font_weight(FontWeight::BOLD)
                                .text_color(if overridden {
                                    palette.amber
                                } else {
                                    palette.accent
                                })
                                .child(eff_score.to_string()),
                        )
                        .child(mini_btn(
                            ("rm-sc-p", idx),
                            "+25",
                            false,
                            palette.bg_elevated,
                            palette.text_secondary,
                            palette,
                            density,
                            move |w, cx| on_nudge_p(k_plus.clone(), 25, w, cx),
                        ))
                        .when(overridden, |el| {
                            el.child(mini_btn(
                                ("rm-sc-r", idx),
                                "重置",
                                false,
                                palette.bg_elevated,
                                palette.text_muted,
                                palette,
                                density,
                                move |w, cx| on_reset(k_reset.clone(), w, cx),
                            ))
                        }),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .child(mini_btn(
                            ("rm-same", idx),
                            "同队",
                            false,
                            palette.bg_elevated,
                            palette.text_secondary,
                            palette,
                            density,
                            move |w, cx| on_pair_same(k_same.clone(), true, w, cx),
                        ))
                        .child(mini_btn(
                            ("rm-split", idx),
                            "拆开",
                            false,
                            palette.bg_elevated,
                            palette.text_secondary,
                            palette,
                            density,
                            move |w, cx| on_pair_split(k_split.clone(), false, w, cx),
                        ))
                        .when(can_add_member && !m.is_roster_member, |el| {
                            if enrolling_puuids.contains(m.puuid.as_str()) {
                                el.child(badge_pill_sized(
                                    "加入中...",
                                    palette.accent_soft,
                                    palette.accent,
                                    badge_fs,
                                ))
                            } else {
                                el.child(mini_btn(
                                    ("rm-add", idx),
                                    "+ 入名单",
                                    true,
                                    palette.amber_soft,
                                    palette.amber,
                                    palette,
                                    density,
                                    move |w, cx| on_add(member_clone.clone(), w, cx),
                                ))
                            }
                        }),
                ),
        )
}

#[allow(clippy::too_many_arguments)]
fn mini_btn(
    id: impl Into<ElementId>,
    label: &'static str,
    active: bool,
    active_bg: Hsla,
    active_fg: Hsla,
    palette: Palette,
    density: DensityMetrics,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .px(px(6.0))
        .py(px(if density.is_compact { 2.0 } else { 3.0 }))
        .rounded(px(density.radius))
        .bg(if active {
            active_bg
        } else {
            palette.bg_elevated
        })
        .border_1()
        .border_color(if active { active_fg } else { palette.border })
        .text_size(px((density.fs_xs - 0.5).max(10.0)))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(if active {
            active_fg
        } else {
            palette.text_secondary
        })
        .cursor_pointer()
        .hover(|s| s.bg(palette.bg_hover))
        .on_click(move |_, w, cx| on_click(w, cx))
        .child(label)
}

fn render_sandbox_panel(
    state: &RoomViewState,
    members: &[ResolvedLobbyMember],
    palette: Palette,
    density: DensityMetrics,
    cb: &RoomCallbacks,
) -> Div {
    let mut panel = div()
        .flex_1()
        .min_w(px(360.0))
        .flex()
        .flex_col()
        .gap(px(density.gap));

    if let Some(plan) = state.plans.get(state.current_plan_idx) {
        let total = state.plans.len();
        let idx = state.current_plan_idx;
        let blue_pct = (plan.blue_win_prob * 100.0).clamp(0.0, 100.0);
        let red_pct = 100.0 - blue_pct;
        let win_prob_diff = (blue_pct - red_pct).abs();
        let on_prev = cb.on_cycle_plan.clone();
        let on_next = cb.on_cycle_plan.clone();

        let plan_tabs = div()
            .flex()
            .items_center()
            .gap_1()
            .flex_wrap()
            .children((0..total.min(5)).map(|i| {
                let active = i == idx;
                let on_sel = cb.on_select_plan.clone();
                div()
                    .id(("rm-plan-tab", i))
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .border_1()
                    .border_color(if active {
                        palette.accent
                    } else {
                        palette.border
                    })
                    .bg(if active {
                        palette.accent_soft
                    } else {
                        palette.bg_elevated
                    })
                    .text_size(px(11.0))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active {
                        palette.accent
                    } else {
                        palette.text_secondary
                    })
                    .cursor_pointer()
                    .on_click(move |_, w, cx| on_sel(i, w, cx))
                    .child(format!("方案 {}", i + 1))
            }))
            .when(total > 5, |el| {
                el.child(mini_btn(
                    "rm-plan-prev",
                    "‹",
                    false,
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette,
                    density,
                    move |w, cx| on_prev(-1, w, cx),
                ))
                .child(mini_btn(
                    "rm-plan-next",
                    "›",
                    false,
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette,
                    density,
                    move |w, cx| on_next(1, w, cx),
                ))
            });

        let prob_bar = div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap_2()
                    .text_size(px(12.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(palette.blue)
                                    .child(format!("蓝方 {blue_pct:.1}%")),
                            )
                            .child(div().text_color(palette.text_muted).child("vs"))
                            .child(
                                div()
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(palette.red)
                                    .child(format!("红方 {red_pct:.1}%")),
                            ),
                    )
                    .child(plan_tabs),
            )
            .child(
                div()
                    .w_full()
                    .h(px(10.0))
                    .rounded(px(4.0))
                    .overflow_hidden()
                    .border_1()
                    .border_color(palette.border)
                    .flex()
                    .child(
                        div()
                            .h_full()
                            .w(relative(blue_pct as f32 / 100.0))
                            .bg(palette.blue),
                    )
                    .child(div().flex_1().h_full().bg(palette.red)),
            );

        let teams = div()
            .flex()
            .gap(px(density.gap))
            .flex_wrap()
            .child(render_team_card(
                "蓝方 BLUE",
                &plan.blue,
                true,
                state,
                palette,
                density,
            ))
            .child(render_team_card(
                "红方 RED",
                &plan.red,
                false,
                state,
                palette,
                density,
            ));

        let footer = div()
            .pt_2()
            .border_t_1()
            .border_color(palette.border)
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap_2()
            .text_size(px(density.fs_xs))
            .text_color(palette.text_muted)
            .child(format!(
                "推荐方案 #{} / {} · 胜率差 {:.1}% · 蓝波动 {:.1} / 红波动 {:.1}",
                idx + 1,
                total,
                win_prob_diff,
                plan.blue.spread,
                plan.red.spread
            ))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(palette.text_secondary)
                    .child(format!("均分差 {:.1}", plan.score_gap)),
            );

        panel = panel.child(
            card(palette, density)
                .flex()
                .flex_col()
                .gap(px(density.gap))
                .child(prob_bar)
                .child(teams)
                .child(footer),
        );
    } else {
        panel = panel.child(
            card(palette, density)
                .py_10()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .text_size(px(density.fs_sm))
                .text_color(palette.text_muted)
                .child("点击右上角「计算分队方案」生成 OpenSkill 胜率预测与 5v5 蓝红分队。")
                .child("可在左侧成员池锁蓝/锁红、临时微调 ±25 分或设定同队/拆开约束。"),
        );
    }

    panel.child(render_constraints_card(
        state, members, palette, density, cb,
    ))
}

fn render_team_card(
    title: &'static str,
    team: &TeamSummary,
    is_blue: bool,
    state: &RoomViewState,
    palette: Palette,
    density: DensityMetrics,
) -> Div {
    let accent = if is_blue { palette.blue } else { palette.red };
    let tint = if is_blue {
        palette.blue_team_bg
    } else {
        palette.red_team_bg
    };
    let locked_list = if is_blue {
        &state.constraints.locked_blue
    } else {
        &state.constraints.locked_red
    };
    let badge_fs = (density.fs_xs - 0.5).max(10.0);

    div()
        .flex_1()
        .min_w(px(210.0))
        .rounded(px(density.radius_lg))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_card)
        .overflow_hidden()
        .child(div().w_full().h(px(3.0)).bg(accent))
        .child(
            div()
                .px_3()
                .py(px(if density.is_compact { 7.0 } else { 9.0 }))
                .bg(tint)
                .border_b_1()
                .border_color(palette.border)
                .flex()
                .items_center()
                .justify_between()
                .text_size(px(density.fs_sm))
                .child(
                    div()
                        .font_weight(FontWeight::BOLD)
                        .text_color(accent)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(density.fs_xs))
                        .text_color(palette.text_secondary)
                        .child(format!(
                            "总 {} · 均 {:.1}",
                            team.total_score, team.mean_score
                        )),
                ),
        )
        .children(team.members.iter().enumerate().map(|(i, m)| {
            let is_locked = locked_list.contains(&m.id);
            div()
                .px_3()
                .py(px(density.row_py))
                .when(i > 0, |el| el.border_t_1().border_color(palette.border))
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(density.fs_sm))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .truncate()
                                .child(m.name.clone()),
                        )
                        .when(!m.is_roster_member, |el| {
                            el.child(badge_pill_sized(
                                "新面孔",
                                palette.amber_soft,
                                palette.amber,
                                badge_fs,
                            ))
                        })
                        .when(is_locked, |el| {
                            el.child(badge_pill_sized(
                                "已锁",
                                palette.bg_elevated,
                                palette.text_muted,
                                badge_fs,
                            ))
                        }),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(px(density.fs_sm))
                        .font_weight(FontWeight::BOLD)
                        .text_color(accent)
                        .child(format!("{} 分", m.score)),
                )
        }))
}

fn render_constraints_card(
    state: &RoomViewState,
    members: &[ResolvedLobbyMember],
    palette: Palette,
    density: DensityMetrics,
    cb: &RoomCallbacks,
) -> Div {
    let name_of = |id: &str| -> String {
        members
            .iter()
            .find(|m| RoomViewState::member_key(m) == id)
            .map(|m| m.display_name.clone())
            .unwrap_or_else(|| id.to_string())
    };
    let on_clear = cb.on_clear_constraints.clone();
    let same_len = state.constraints.same_team.len();
    let split_len = state.constraints.split_pairs.len();
    let has_any = same_len > 0
        || split_len > 0
        || !state.constraints.locked_blue.is_empty()
        || !state.constraints.locked_red.is_empty();

    let mut row = div().flex().flex_wrap().gap_2();
    for (idx, (a, b)) in state.constraints.same_team.iter().enumerate() {
        let on_rm = cb.on_remove_constraint.clone();
        row = row.child(action_btn(
            ("rm-c-same", idx),
            format!("同队: {} & {} ×", name_of(a), name_of(b)),
            palette.blue_soft,
            palette.blue,
            palette.bg_hover,
            palette.blue,
            density,
            move |w, cx| on_rm(true, idx, w, cx),
        ));
    }
    for (idx, (a, b)) in state.constraints.split_pairs.iter().enumerate() {
        let on_rm = cb.on_remove_constraint.clone();
        row = row.child(action_btn(
            ("rm-c-split", idx),
            format!("拆开: {} & {} ×", name_of(a), name_of(b)),
            palette.red_soft,
            palette.red,
            palette.bg_hover,
            palette.red,
            density,
            move |w, cx| on_rm(false, idx, w, cx),
        ));
    }
    if same_len == 0 && split_len == 0 {
        row = row.child(
            div()
                .text_size(px(density.fs_xs))
                .text_color(palette.text_muted)
                .child("依次点击两名玩家的「同队」或「拆开」可添加配对约束，再次点击标签可移除。"),
        );
    }

    card(palette, density)
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(section_title("分队约束", palette, density))
                .when(has_any, |el| {
                    el.child(action_btn(
                        "room-c-clear",
                        "清空约束",
                        palette.bg_elevated,
                        palette.text_muted,
                        palette.bg_hover,
                        palette.border,
                        density,
                        move |w, cx| on_clear(w, cx),
                    ))
                }),
        )
        .child(row)
}

/// 生成可复制到剪贴板的房间分队文本。
pub fn format_plan_for_clipboard(plan: &TeamPlan, idx: usize, total: usize) -> String {
    let blue_prob = (plan.blue_win_prob * 100.0).clamp(0.0, 100.0);
    let red_prob = 100.0 - blue_prob;
    let win_prob_diff = (blue_prob - red_prob).abs();
    let format_members = |members: &[zhenxin_core::BalanceMember]| -> String {
        members
            .iter()
            .map(|m| {
                if m.is_roster_member {
                    format!("{} ({})", m.name, m.score)
                } else {
                    format!("{} [新面孔] ({})", m.name, m.score)
                }
            })
            .collect::<Vec<_>>()
            .join("、")
    };

    format!(
        "ZhenxinHex 分队方案 #{} / {}\n均分差：{:.1} ｜ 胜率差：{:.1}%\n蓝方（总分 {} / 均分 {:.1} / 预测胜率 {:.1}%）：{}\n红方（总分 {} / 均分 {:.1} / 预测胜率 {:.1}%）：{}",
        idx + 1,
        total,
        plan.score_gap,
        win_prob_diff,
        plan.blue.total_score,
        plan.blue.mean_score,
        blue_prob,
        format_members(&plan.blue.members),
        plan.red.total_score,
        plan.red.mean_score,
        red_prob,
        format_members(&plan.red.members),
    )
}
