//! 房间识别与均衡分组视图。
//!
//! 支持「实时房间」（5 秒轮询 LCU 自定义房间）和「离线选人」（从本地/缓存名单勾选 2–10 人）双模式；
//! 提供新面孔识别（默认 1500 分，管理员可一键录入名单）、锁边/同队/拆开约束、临时分数微调、
//! OpenSkill 胜率预测条、多方案切换以及一键复制分组文本到剪贴板。

use crate::state::{RoomMode, RoomViewState};
use crate::theme::Palette;
use crate::ui::{badge_pill, confidence_badge};
use crate::views::{
    action_btn, card, section_title, ActionCb, BoolUsizeCb, I32Cb, StrBoolCb, StrCb, StrI32Cb,
    StrI8Cb,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    div, px, App, Div, FontWeight, InteractiveElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window,
};
use std::collections::HashSet;
use std::rc::Rc;
use zhenxin_core::{PlayerProfile, ResolvedLobbyMember, TeamPlan};

type RoomModeCb = Rc<dyn Fn(RoomMode, &mut Window, &mut App)>;
type QuickAddCb = Rc<dyn Fn(ResolvedLobbyMember, &mut Window, &mut App)>;

/// 分组视图回调集合。
pub struct RoomCallbacks {
    pub on_switch_mode: RoomModeCb,
    pub on_refresh_live: ActionCb,
    pub on_toggle_offline_player: StrCb,
    pub on_clear_offline: ActionCb,
    pub on_toggle_lock: StrI8Cb,           // 1=锁蓝, -1=锁红, 0=解锁
    pub on_pick_pair: StrBoolCb,           // bool: true=同队, false=拆开
    pub on_remove_constraint: BoolUsizeCb, // true=same_team
    pub on_clear_constraints: ActionCb,
    pub on_nudge_score: StrI32Cb,
    pub on_reset_score: StrCb,
    pub on_quick_add_roster: QuickAddCb,
    pub on_compute: ActionCb,
    pub on_cycle_plan: I32Cb,
    pub on_copy_plan: ActionCb,
}

/// 渲染房间识别与均衡分组页。
pub fn render_room_view(
    state: &RoomViewState,
    roster: &[PlayerProfile],
    display_base: i32,
    is_admin: bool,
    palette: Palette,
    cb: RoomCallbacks,
) -> Div {
    let members = state.active_members(roster, display_base);
    let mut root = div().w_full().flex().flex_col().gap_4();

    // 顶部模式切换栏
    let on_live = cb.on_switch_mode.clone();
    let on_off = cb.on_switch_mode.clone();
    let on_refresh = cb.on_refresh_live.clone();
    let on_compute = cb.on_compute.clone();
    let mode_bar = card(palette)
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
                .gap_2()
                .child(section_title("房间识别与均衡分组", palette))
                .child(mode_chip(
                    "room-mode-live",
                    "实时房间",
                    state.mode == RoomMode::Live,
                    palette,
                    move |w, cx| {
                        on_live(RoomMode::Live, w, cx);
                    },
                ))
                .child(mode_chip(
                    "room-mode-offline",
                    "离线选人",
                    state.mode == RoomMode::Offline,
                    palette,
                    move |w, cx| {
                        on_off(RoomMode::Offline, w, cx);
                    },
                ))
                .child(badge_pill(
                    format!("当前 {} 人", members.len()),
                    palette.accent_soft,
                    palette.accent,
                ))
                .when(
                    state.mode == RoomMode::Live && state.in_custom_lobby,
                    |el| {
                        el.child(badge_pill(
                            "已检测到自定义房间",
                            palette.green_soft,
                            palette.green,
                        ))
                    },
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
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
                        move |w, cx| on_refresh(w, cx),
                    ))
                })
                .child(action_btn(
                    "room-compute-btn",
                    "计算均衡方案",
                    palette.accent,
                    palette.accent_fg,
                    palette.accent_hover,
                    palette.accent,
                    move |w, cx| on_compute(w, cx),
                )),
        );
    root = root.child(mode_bar);

    if let Some(err) = &state.error {
        root = root.child(
            card(palette)
                .border_color(palette.red)
                .bg(palette.red_soft)
                .text_size(px(12.0))
                .text_color(palette.red)
                .child(err.clone()),
        );
    }
    if let Some(msg) = &state.notice {
        root = root.child(
            card(palette)
                .border_color(palette.green)
                .bg(palette.green_soft)
                .text_size(px(12.0))
                .text_color(palette.green)
                .child(msg.clone()),
        );
    }

    if state.mode == RoomMode::Offline {
        root = root.child(render_offline_picker(state, roster, palette, &cb));
    }

    root = root.child(render_members_panel(
        state, &members, is_admin, palette, &cb,
    ));
    root = root.child(render_constraints_panel(state, &members, palette, &cb));
    root = root.child(render_plan_panel(state, palette, &cb));
    root
}

fn mode_chip(
    id: &'static str,
    label: &'static str,
    active: bool,
    palette: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl gpui_kit::IntoElement {
    div()
        .id(id)
        .px(px(10.0))
        .py(px(4.0))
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
        .on_click(move |_, w, cx| on_click(w, cx))
        .child(label)
}

fn render_offline_picker(
    state: &RoomViewState,
    roster: &[PlayerProfile],
    palette: Palette,
    cb: &RoomCallbacks,
) -> Div {
    let selected: HashSet<&str> = state
        .selected_offline_ids
        .iter()
        .map(String::as_str)
        .collect();
    let on_clear = cb.on_clear_offline.clone();
    card(palette)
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
                ))
                .child(action_btn(
                    "room-off-clear",
                    "清空选择",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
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
                        .px(px(10.0))
                        .py(px(4.0))
                        .rounded(px(6.0))
                        .text_size(px(12.0))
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

fn render_members_panel(
    state: &RoomViewState,
    members: &[ResolvedLobbyMember],
    is_admin: bool,
    palette: Palette,
    cb: &RoomCallbacks,
) -> Div {
    if members.is_empty() {
        let tip = if state.mode == RoomMode::Live {
            "尚未检测到自定义房间成员。进入 LOL 自定义房间后会自动识别，或切换为「离线选人」。"
        } else {
            "请在上方勾选需要参与分组的名单成员。"
        };
        return card(palette)
            .py_6()
            .flex()
            .justify_center()
            .text_size(px(12.0))
            .text_color(palette.text_muted)
            .child(tip);
    }

    card(palette)
        .flex()
        .flex_col()
        .gap_2()
        .child(section_title("待分组玩家", palette))
        .children(members.iter().enumerate().map(|(i, m)| {
            let key = RoomViewState::member_key(m);
            let eff_score = state.effective_score(m);
            let overridden = state.score_overrides.contains_key(&key);
            let (conf_label, conf_color) = confidence_badge(m.confidence, palette);
            let is_blue = state.constraints.locked_blue.contains(&key);
            let is_red = state.constraints.locked_red.contains(&key);
            let is_pending = state.pending_pair_member.as_deref() == Some(key.as_str());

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
                .px_3()
                .py(px(6.0))
                .rounded(px(6.0))
                .border_1()
                .border_color(if is_pending {
                    palette.amber
                } else {
                    palette.border
                })
                .bg(palette.bg_elevated)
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
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child(m.display_name.clone()),
                        )
                        .when(!m.is_roster_member, |el| {
                            el.child(badge_pill("新面孔", palette.amber_soft, palette.amber))
                        })
                        .when(m.is_roster_member, |el| {
                            el.child(badge_pill(conf_label, palette.bg_card, conf_color))
                        })
                        .when(overridden, |el| {
                            el.child(badge_pill("手改", palette.accent_soft, palette.accent))
                        })
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(palette.text_muted)
                                .child(m.account_label.clone()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(if overridden {
                                    palette.amber
                                } else {
                                    palette.accent
                                })
                                .child(format!("{eff_score}")),
                        )
                        .child(action_btn(
                            ("rm-sc-m", i),
                            "-25",
                            palette.bg_card,
                            palette.text_secondary,
                            palette.bg_hover,
                            palette.border,
                            move |w, cx| {
                                on_nudge_m(k_minus.clone(), -25, w, cx);
                            },
                        ))
                        .child(action_btn(
                            ("rm-sc-p", i),
                            "+25",
                            palette.bg_card,
                            palette.text_secondary,
                            palette.bg_hover,
                            palette.border,
                            move |w, cx| {
                                on_nudge_p(k_plus.clone(), 25, w, cx);
                            },
                        ))
                        .when(overridden, |el| {
                            el.child(action_btn(
                                ("rm-sc-r", i),
                                "重置",
                                palette.bg_card,
                                palette.text_muted,
                                palette.bg_hover,
                                palette.border,
                                move |w, cx| {
                                    on_reset(k_reset.clone(), w, cx);
                                },
                            ))
                        })
                        .child(action_btn(
                            ("rm-lock-b", i),
                            "锁蓝",
                            if is_blue {
                                palette.accent_soft
                            } else {
                                palette.bg_card
                            },
                            if is_blue {
                                palette.accent
                            } else {
                                palette.text_secondary
                            },
                            palette.bg_hover,
                            if is_blue {
                                palette.accent
                            } else {
                                palette.border
                            },
                            move |w, cx| on_lock_b(k_b.clone(), if is_blue { 0 } else { 1 }, w, cx),
                        ))
                        .child(action_btn(
                            ("rm-lock-r", i),
                            "锁红",
                            if is_red {
                                palette.red_soft
                            } else {
                                palette.bg_card
                            },
                            if is_red {
                                palette.red
                            } else {
                                palette.text_secondary
                            },
                            palette.bg_hover,
                            if is_red { palette.red } else { palette.border },
                            move |w, cx| on_lock_r(k_r.clone(), if is_red { 0 } else { -1 }, w, cx),
                        ))
                        .child(action_btn(
                            ("rm-same", i),
                            "同队",
                            palette.bg_card,
                            palette.text_secondary,
                            palette.bg_hover,
                            palette.border,
                            move |w, cx| {
                                on_pair_same(k_same.clone(), true, w, cx);
                            },
                        ))
                        .child(action_btn(
                            ("rm-split", i),
                            "拆开",
                            palette.bg_card,
                            palette.text_secondary,
                            palette.bg_hover,
                            palette.border,
                            move |w, cx| {
                                on_pair_split(k_split.clone(), false, w, cx);
                            },
                        ))
                        .when(is_admin && !m.is_roster_member, |el| {
                            el.child(action_btn(
                                ("rm-add", i),
                                "录入名单",
                                palette.amber_soft,
                                palette.amber,
                                palette.bg_hover,
                                palette.amber,
                                move |w, cx| {
                                    on_add(member_clone.clone(), w, cx);
                                },
                            ))
                        }),
                )
        }))
}

fn render_constraints_panel(
    state: &RoomViewState,
    members: &[ResolvedLobbyMember],
    palette: Palette,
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
            palette.accent_soft,
            palette.accent,
            palette.bg_hover,
            palette.accent,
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
            move |w, cx| on_rm(false, idx, w, cx),
        ));
    }
    if same_len == 0 && split_len == 0 {
        row = row.child(
            div()
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child(
                "点击两名玩家的「同队」或「拆开」按钮可添加配对约束（再次点击已添加标签可移除）。",
            ),
        );
    }

    card(palette)
        .flex()
        .flex_col()
        .gap_2()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(section_title("分组约束", palette))
                .when(has_any, |el| {
                    el.child(action_btn(
                        "room-c-clear",
                        "清空约束",
                        palette.bg_elevated,
                        palette.text_muted,
                        palette.bg_hover,
                        palette.border,
                        move |w, cx| {
                            on_clear(w, cx);
                        },
                    ))
                }),
        )
        .child(row)
}

fn render_plan_panel(state: &RoomViewState, palette: Palette, cb: &RoomCallbacks) -> Div {
    let Some(plan) = state.plans.get(state.current_plan_idx) else {
        return card(palette)
            .py_6()
            .flex()
            .justify_center()
            .text_size(px(12.0))
            .text_color(palette.text_muted)
            .child("点击右上角「计算均衡方案」生成 OpenSkill 胜率预测与蓝红分队。");
    };
    let total = state.plans.len();
    let idx = state.current_plan_idx;
    let on_prev = cb.on_cycle_plan.clone();
    let on_next = cb.on_cycle_plan.clone();
    let on_copy = cb.on_copy_plan.clone();

    let blue_pct = (plan.blue_win_prob * 100.0).clamp(0.0, 100.0);
    let red_pct = 100.0 - blue_pct;

    card(palette)
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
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
                        .child(section_title(
                            format!("推荐方案 #{} / {}", idx + 1, total),
                            palette,
                        ))
                        .child(badge_pill(
                            format!("均分差 {:.1}", plan.score_gap),
                            palette.bg_elevated,
                            palette.text_secondary,
                        ))
                        .child(badge_pill(
                            format!("胜率差 {:.1}%", plan.prob_gap * 100.0),
                            palette.accent_soft,
                            palette.accent,
                        )),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(action_btn(
                            "room-plan-prev",
                            "上一套",
                            palette.bg_elevated,
                            palette.text_secondary,
                            palette.bg_hover,
                            palette.border,
                            move |w, cx| {
                                on_prev(-1, w, cx);
                            },
                        ))
                        .child(action_btn(
                            "room-plan-next",
                            "下一套",
                            palette.bg_elevated,
                            palette.text_secondary,
                            palette.bg_hover,
                            palette.border,
                            move |w, cx| {
                                on_next(1, w, cx);
                            },
                        ))
                        .child(action_btn(
                            "room-plan-copy",
                            "复制方案",
                            palette.accent,
                            palette.accent_fg,
                            palette.accent_hover,
                            palette.accent,
                            move |w, cx| {
                                on_copy(w, cx);
                            },
                        )),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(10.0))
                .rounded(px(5.0))
                .overflow_hidden()
                .bg(palette.red_team_bg)
                .border_1()
                .border_color(palette.border)
                .flex()
                .child(
                    div()
                        .w(gpui_kit::relative(blue_pct as f32 / 100.0))
                        .h_full()
                        .bg(palette.accent),
                )
                .child(div().flex_1().h_full().bg(palette.red)),
        )
        .child(
            div()
                .flex()
                .justify_between()
                .text_size(px(11.5))
                .text_color(palette.text_secondary)
                .child(format!(
                    "蓝方预测胜率 {blue_pct:.1}% · 总分 {} · 均分 {:.1} · 均分波动 {:.1}",
                    plan.blue.total_score, plan.blue.mean_score, plan.blue.spread
                ))
                .child(format!(
                    "红方预测胜率 {red_pct:.1}% · 总分 {} · 均分 {:.1} · 均分波动 {:.1}",
                    plan.red.total_score, plan.red.mean_score, plan.red.spread
                )),
        )
        .child(
            div()
                .flex()
                .gap_3()
                .flex_wrap()
                .child(render_team_card("蓝方 (Blue)", &plan.blue, true, palette))
                .child(render_team_card("红方 (Red)", &plan.red, false, palette)),
        )
}

fn render_team_card(
    title: &'static str,
    team: &zhenxin_core::TeamSummary,
    is_blue: bool,
    palette: Palette,
) -> Div {
    let accent = if is_blue { palette.accent } else { palette.red };
    let tint = if is_blue {
        palette.blue_team_bg
    } else {
        palette.red_team_bg
    };
    div()
        .flex_1()
        .min_w(px(260.0))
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
                        .text_size(px(12.5))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(accent)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(palette.text_secondary)
                        .child(format!(
                            "总分 {} · 均分 {:.1}",
                            team.total_score, team.mean_score
                        )),
                ),
        )
        .children(team.members.iter().enumerate().map(|(i, m)| {
            div()
                .px_3()
                .py_2()
                .flex()
                .items_center()
                .justify_between()
                .border_t_1()
                .border_color(palette.border)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(badge_pill(
                            format!("{}.", i + 1),
                            palette.bg_card,
                            palette.text_muted,
                        ))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(palette.text_primary)
                                .child(m.name.clone()),
                        )
                        .when(!m.is_roster_member, |el| {
                            el.child(badge_pill("新面孔", palette.amber_soft, palette.amber))
                        }),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(accent)
                        .child(format!("{} 分", m.score)),
                )
        }))
}

/// 生成可复制到剪贴板的房间分组文本。
pub fn format_plan_for_clipboard(plan: &TeamPlan, idx: usize, total: usize) -> String {
    let blue_prob = (plan.blue_win_prob * 100.0).clamp(0.0, 100.0);
    let red_prob = 100.0 - blue_prob;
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
        "ZhenxinHex 分组方案 #{} / {}\n均分差：{:.1} ｜ 胜率差：{:.1}%\n蓝方（总分 {} / 均分 {:.1} / 预测胜率 {:.1}%）：{}\n红方（总分 {} / 均分 {:.1} / 预测胜率 {:.1}%）：{}",
        idx + 1,
        total,
        plan.score_gap,
        plan.prob_gap * 100.0,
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
