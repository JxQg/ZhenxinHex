//! 房间识别与房间分队视图（左-右分屏 5v5 战术沙盘）。
//!
//! 左侧为模式成员池（支持锁蓝/锁红、同队/拆开约束、±25 临时改分与访客快捷录入），
//! 右侧为 5v5 蓝红对称阵营沙盘、预测胜率天平条、多方案切换与约束标签区。

use super::insights::{matchup_line, with_matchup};
use crate::community::{Community, TeamBoard};
use crate::insights::Insights;
use crate::state::{RoomMode, RoomViewState, RosterState, MAX_SCORE_NUDGE, SCORE_NUDGE_STEP};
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

const WAITING_FOR_RESULT: &str = "上局尚未结算 · 可手动重算";

type RoomModeCb = Rc<dyn Fn(RoomMode, &mut Window, &mut App)>;
type QuickAddCb = Rc<dyn Fn(ResolvedLobbyMember, &mut Window, &mut App)>;
type RegistrationCb = Rc<dyn Fn(Option<String>, &mut Window, &mut App)>;

/// 分组视图回调集合。
pub struct RoomCallbacks {
    pub on_switch_mode: RoomModeCb,
    pub on_refresh_live: ActionCb,
    pub on_registration: RegistrationCb,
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
    pub on_publish_plan: ActionCb,
}

/// 渲染左-右分屏 5v5 房间分队战术沙盘。
#[allow(clippy::too_many_arguments)]
pub fn render_room_view(
    insights: &Insights,
    state: &RoomViewState,
    roster: &RosterState,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    palette: Palette,
    density: DensityMetrics,
    community: &Community,
    cb: RoomCallbacks,
) -> Div {
    let members = state.active_members(&roster.players);
    let online = can_add_member && roster.publication().is_some();
    let registration = state.active_registration(chrono::Utc::now().timestamp_millis());
    let on_registration = cb.on_registration.clone();
    let mut root = div().w_full().flex().flex_col().gap(px(density.gap));
    let badge_fs = (density.fs_xs - 0.5).max(10.0);

    let on_live = cb.on_switch_mode.clone();
    let on_off = cb.on_switch_mode.clone();
    let on_refresh = cb.on_refresh_live.clone();
    let on_clear_c = cb.on_clear_constraints.clone();
    let on_compute = cb.on_compute.clone();
    let on_copy = cb.on_copy_plan.clone();
    let on_publish = cb.on_publish_plan.clone();
    let current = community.current();
    let shared = current.and_then(|room| {
        room.plan
            .as_ref()
            .filter(|plan| plan.round == room.round && Community::plan_is_current(roster, plan))
    });
    let stale_plan = current.is_some_and(|room| {
        room.plan.as_ref().is_some_and(|plan| {
            plan.round == room.round && !Community::plan_is_current(roster, plan)
        })
    });
    let can_publish = !community.unsupported
        && community.is_host
        && community.can_publish
        && state.mode == RoomMode::Live
        && !state.balancing
        && state.plans.get(state.current_plan_idx).is_some();
    let board = community.board.as_ref().filter(|board| {
        state.mode == RoomMode::Live
            && match shared {
                Some(plan) => board.round == plan.round && board.plan == plan.plan,
                None => state.plans.is_empty(),
            }
    });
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
                    "手动选人",
                    state.mode == RoomMode::Manual,
                    false,
                    palette,
                    density,
                    move |w, cx| on_off(RoomMode::Manual, w, cx),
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
                .when(
                    can_add_member && state.mode == RoomMode::Live && state.in_custom_lobby,
                    |el| {
                        let label = if state.registration_pending {
                            "登记处理中…"
                        } else if registration.is_some() {
                            "取消登记"
                        } else {
                            "登记本局内战"
                        };
                        let cancel_id = registration.map(|reg| reg.id.clone());
                        el.child(action_btn(
                            "room-registration",
                            label,
                            palette.bg_elevated,
                            palette.text_primary,
                            palette.bg_hover,
                            palette.border,
                            density,
                            move |w, cx| on_registration(cancel_id.clone(), w, cx),
                        ))
                    },
                )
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
                .when(online, |el| {
                    el.child(action_btn(
                        "room-compute-btn",
                        if state.balancing {
                            "计算中…"
                        } else {
                            "计算个人方案"
                        },
                        palette.accent,
                        palette.accent_fg,
                        palette.accent_hover,
                        palette.accent,
                        density,
                        move |w, cx| on_compute(w, cx),
                    ))
                })
                .when(online && !state.plans.is_empty(), |el| {
                    el.child(action_btn(
                        "room-copy-top",
                        "复制个人方案",
                        palette.bg_elevated,
                        palette.text_primary,
                        palette.bg_hover,
                        palette.border,
                        density,
                        move |w, cx| on_copy(w, cx),
                    ))
                })
                .when(can_publish, |el| {
                    el.child(action_btn(
                        "room-publish-plan",
                        "发布当前试算",
                        palette.accent_soft,
                        palette.accent,
                        palette.bg_hover,
                        palette.border,
                        density,
                        move |w, cx| on_publish(w, cx),
                    ))
                }),
        );
    root = root.child(mode_bar);
    let mut info = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .text_size(px(density.fs_xs))
        .text_color(palette.text_muted);
    if !online {
        info = info.child("名单未经在线核实 · 仅供查看和选人，联网刷新后可计算方案");
    }
    if stale_plan && online {
        info = info.child("共享方案已过期，请使用当前评分批次重新分队。");
    }
    if !roster.run_id.is_empty() {
        info = info.child(format!(
            "评分批次 {} · {}",
            roster.run_id, roster.rule_version
        ));
    }
    if members.iter().any(|m| m.games_count == 0) {
        info = info.child("有新人尚无计分记录，预测仅供参考");
    }
    if state.mode == RoomMode::Live
        && shared.is_none()
        && community.board.as_ref().is_some_and(|board| {
            board.waiting && state.plans.get(state.current_plan_idx) == Some(&board.plan)
        })
    {
        info = info.child(badge_pill_sized(
            WAITING_FOR_RESULT,
            palette.amber_soft,
            palette.amber,
            badge_fs,
        ));
    }
    if !state.score_overrides.is_empty() || members.len() != 10 && !members.is_empty() {
        info = info.child(badge_pill_sized(
            "模拟分组 · 不修改正式能力",
            palette.amber_soft,
            palette.amber,
            badge_fs,
        ));
    }
    if state.mode == RoomMode::Live {
        if let Some(reg) = registration {
            if state.matches_registration(reg) {
                let (label, bg, fg) = if state.registration_pending {
                    ("登记状态更新中", palette.amber_soft, palette.amber)
                } else if !can_add_member || state.registration_status_error.is_some() {
                    (
                        "无法核实登记状态 · 上次确认已登记",
                        palette.amber_soft,
                        palette.amber,
                    )
                } else {
                    ("该阵容已登记", palette.green_soft, palette.green)
                };
                info = info.child(badge_pill_sized(label, bg, fg, badge_fs));
            } else if state.in_custom_lobby {
                info = info.child(badge_pill_sized(
                    "原登记与当前阵容不符 · 换人请取消原登记后重新登记",
                    palette.amber_soft,
                    palette.amber,
                    badge_fs,
                ));
            }
        } else if state.in_custom_lobby {
            info = info.child("登记需 10 名参赛者，不会自动入册或改变评分权重");
        }
        if let Some(message) = &state.registration_feedback {
            info = info.child(message.clone());
        }
        if let Some(error) = &state.registration_status_error {
            info = info.child(format!("登记状态暂未核实，下次轮询将重试：{error}"));
        }
    }
    root = root.child(info);
    let live_error = (state.mode == RoomMode::Live)
        .then_some(state.live_error.as_ref())
        .flatten();
    if let Some(err) = live_error.or(state.error.as_ref()) {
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
    if let Some(msg) = state
        .notice
        .as_ref()
        .filter(|_| live_error.is_none() && state.error.is_none())
    {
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

    if state.mode == RoomMode::Manual {
        root = root.child(render_offline_picker(
            insights,
            state,
            &roster.players,
            palette,
            density,
            &cb,
        ));
    }
    if let Some(board) = board {
        root = root.child(render_board(
            insights,
            roster,
            board,
            shared.is_some(),
            palette,
            density,
        ));
    }

    let split = div()
        .w_full()
        .flex()
        .items_start()
        .gap(px(density.gap))
        .flex_wrap()
        .child(render_pool_panel(
            insights,
            state,
            &members,
            can_add_member,
            enrolling_puuids,
            &roster.pending_puuids,
            palette,
            density,
            &cb,
        ))
        .child(render_sandbox_panel(
            insights,
            state,
            &members,
            palette,
            density,
            &cb,
            board.is_some() && shared.is_none(),
        ));

    root.child(split)
}

fn position_label(position: Option<&str>) -> &'static str {
    match position {
        Some("blue") => "蓝方",
        Some("red") => "红方",
        Some("spectator") => "观战",
        Some("away") => "不在房间",
        _ => "未知",
    }
}

fn render_board(
    insights: &Insights,
    roster: &RosterState,
    board: &TeamBoard,
    shared: bool,
    palette: Palette,
    density: DensityMetrics,
) -> Div {
    let sides = [
        (
            "蓝方方案",
            &board.plan.blue,
            "blue",
            palette.blue,
            palette.blue_team_bg,
        ),
        (
            "红方方案",
            &board.plan.red,
            "red",
            palette.red,
            palette.red_team_bg,
        ),
    ];
    card(palette, density)
        .flex()
        .flex_col()
        .gap(px(density.gap_sm))
        .child(
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap_2()
                .child(section_title(
                    if shared {
                        "房间共享方案"
                    } else {
                        "个人自动分队"
                    },
                    palette,
                    density,
                ))
                .when(shared, |el| {
                    el.child(badge_pill_sized(
                        format!("第 {} 轮", board.round),
                        palette.accent_soft,
                        palette.accent,
                        density.fs_xs,
                    ))
                })
                .when(board.waiting, |el| {
                    el.child(badge_pill_sized(
                        WAITING_FOR_RESULT,
                        palette.amber_soft,
                        palette.amber,
                        density.fs_xs,
                    ))
                }),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .gap(px(density.gap_sm))
                .children(
                    sides
                        .into_iter()
                        .map(|(title, team, expected, accent, tint)| {
                            div()
                                .flex_1()
                                .min_w(px(155.))
                                .rounded(px(density.radius))
                                .border_1()
                                .border_color(palette.border)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .px_2()
                                        .py_1()
                                        .bg(tint)
                                        .text_size(px(density.fs_sm))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(accent)
                                        .child(title),
                                )
                                .children(team.members.iter().map(|m| {
                                    let (name, peer) = insights.board_identity(
                                        roster,
                                        board.accounts.get(&m.id).map(String::as_str),
                                        m,
                                    );
                                    let actual = board.positions.get(&m.id).map(String::as_str);
                                    let mine = !board.my_key.is_empty() && board.my_key == m.id;
                                    let color = match actual {
                                        Some(pos) if pos == expected => palette.green,
                                        Some("red" | "blue" | "spectator" | "away") => {
                                            palette.amber
                                        }
                                        _ => palette.text_muted,
                                    };
                                    let row = div()
                                        .px_2()
                                        .py_1()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .border_t_1()
                                        .border_color(palette.border)
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(density.fs_sm))
                                                .text_color(if mine {
                                                    palette.accent
                                                } else {
                                                    palette.text_primary
                                                })
                                                .child(name.to_owned()),
                                        )
                                        .when(mine, |el| {
                                            el.child(badge_pill_sized(
                                                "我",
                                                palette.accent_soft,
                                                palette.accent,
                                                density.fs_xs,
                                            ))
                                        })
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .text_size(px(density.fs_xs))
                                                .text_color(color)
                                                .child(format!("实际：{}", position_label(actual))),
                                        );
                                    with_matchup(row, peer, palette, density)
                                }))
                        }),
                ),
        )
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
    insights: &Insights,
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
                    "手动选人（勾选 2–10 名偶数人数）",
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
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(format!("{} ({})", p.display_name, p.rating.display_score))
                        .when_some(insights.peer(&p.id, true), |el, peer| {
                            el.child(matchup_line(peer, palette, density))
                        })
                })),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_pool_panel(
    insights: &Insights,
    state: &RoomViewState,
    members: &[ResolvedLobbyMember],
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    pending_puuids: &HashSet<String>,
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
            "进入 LOL 自定义房间后会自动识别成员，或切换「手动选人」。"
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
                    insights,
                    state,
                    m,
                    can_add_member,
                    enrolling_puuids,
                    pending_puuids,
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
    insights: &Insights,
    state: &RoomViewState,
    m: &ResolvedLobbyMember,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    pending_puuids: &HashSet<String>,
    palette: Palette,
    density: DensityMetrics,
    cb: &RoomCallbacks,
) -> Div {
    let key = RoomViewState::member_key(m);
    let eff_score = state.effective_score(m);
    let adjustment = state.score_adjustment(&key);
    let overridden = adjustment != 0;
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
                                if m.games_count == 0 {
                                    "新访客"
                                } else {
                                    "访客"
                                },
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
                                "模拟",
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
        .when_some(insights.peer(&key, m.is_roster_member), |el, peer| {
            el.child(matchup_line(peer, palette, density))
        })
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
                        .when(adjustment > -MAX_SCORE_NUDGE, |el| {
                            el.child(mini_btn(
                                ("rm-sc-m", idx),
                                "-25",
                                false,
                                palette.bg_elevated,
                                palette.text_secondary,
                                palette,
                                density,
                                move |w, cx| on_nudge_m(k_minus.clone(), -SCORE_NUDGE_STEP, w, cx),
                            ))
                        })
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
                        .when(adjustment < MAX_SCORE_NUDGE, |el| {
                            el.child(mini_btn(
                                ("rm-sc-p", idx),
                                "+25",
                                false,
                                palette.bg_elevated,
                                palette.text_secondary,
                                palette,
                                density,
                                move |w, cx| on_nudge_p(k_plus.clone(), SCORE_NUDGE_STEP, w, cx),
                            ))
                        })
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
                            } else if pending_puuids.contains(m.puuid.trim()) {
                                el.child(badge_pill_sized(
                                    "待发布",
                                    palette.amber_soft,
                                    palette.amber,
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
    insights: &Insights,
    state: &RoomViewState,
    members: &[ResolvedLobbyMember],
    palette: Palette,
    density: DensityMetrics,
    cb: &RoomCallbacks,
    auto_board_visible: bool,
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

        let visible_tabs = plan_tabs(&state.plans, idx);
        let plan_tabs = div()
            .flex()
            .items_center()
            .gap_1()
            .flex_wrap()
            .children(visible_tabs.into_iter().map(|i| {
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
                    .child(
                        plan_title(&state.plans[i])
                            .map_or_else(|| format!("方案 {}", i + 1), str::to_owned),
                    )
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
                insights,
                state,
                palette,
                density,
            ))
            .child(render_team_card(
                "红方 RED",
                &plan.red,
                false,
                insights,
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
                "{} #{} / {} · 胜率差 {:.1} 个百分点 · 重复搭档成本 {}",
                plan_label(plan),
                idx + 1,
                total,
                win_prob_diff,
                plan.repeat_cost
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
                .child(section_title("个人试算 · 未共享", palette, density))
                .child(prob_bar)
                .child(teams)
                .child(footer),
        );
    } else if !auto_board_visible {
        panel = panel.child(
            card(palette, density)
                .py_10()
                .flex()
                .flex_col()
                .items_center()
                .gap_2()
                .text_size(px(density.fs_sm))
                .text_color(palette.text_muted)
                .child("服务端按当前批次生成分队和胜率预测。")
                .child("可锁蓝/锁红、设定同队/拆开约束。调分仅用于模拟，每步 25 分，每人最多 ±1000 分。"),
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
    insights: &Insights,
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
            let row = div()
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
                                "访客",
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
                );
            with_matchup(
                row,
                insights.peer(&m.id, m.is_roster_member),
                palette,
                density,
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

/// 不重新排序服务器方案；轮换推荐、最均衡和当前方案始终可直接选取。
fn plan_tabs(plans: &[TeamPlan], current: usize) -> Vec<usize> {
    let mut tabs: Vec<_> = plans
        .iter()
        .enumerate()
        .filter_map(|(i, p)| (p.recommended || p.most_balanced || i == current).then_some(i))
        .collect();
    for i in 0..plans.len().min(5) {
        if tabs.len() >= 5 {
            break;
        }
        if !tabs.contains(&i) {
            tabs.push(i);
        }
    }
    tabs.sort_unstable();
    tabs
}

fn plan_title(plan: &TeamPlan) -> Option<&'static str> {
    match (plan.recommended, plan.most_balanced) {
        (true, true) => Some("推荐 · 最均衡"),
        (true, false) => Some("轮换推荐"),
        (false, true) => Some("最均衡"),
        _ => None,
    }
}

fn plan_label(plan: &TeamPlan) -> String {
    let title = plan_title(plan).unwrap_or("方案");
    if plan.simulated {
        format!("模拟分组 · {title}")
    } else {
        title.into()
    }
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
                    format!("{} [访客] ({})", m.name, m.score)
                }
            })
            .collect::<Vec<_>>()
            .join("、")
    };

    format!(
        "ZhenxinHex {} #{} / {}\n均分差：{:.1} ｜ 胜率差：{:.1} 个百分点\n蓝方（总分 {} / 均分 {:.1} / 预测胜率 {:.1}%）：{}\n红方（总分 {} / 均分 {:.1} / 预测胜率 {:.1}%）：{}",
        plan_label(plan),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_positions_do_not_infer_seats_from_team_assignments() {
        assert_eq!(position_label(Some("blue")), "蓝方");
        assert_eq!(position_label(Some("red")), "红方");
        assert_eq!(position_label(Some("spectator")), "观战");
        assert_eq!(position_label(Some("away")), "不在房间");
        assert_eq!(position_label(Some("unknown")), "未知");
        assert_eq!(position_label(None), "未知");
    }

    #[test]
    fn v2_special_plans_are_visible_even_beyond_first_page() {
        let mut plans = vec![TeamPlan::default(); 126];
        plans[0].recommended = true;
        plans[0].simulated = true;
        plans[36].most_balanced = true;
        let visible = plan_tabs(&plans, 93);
        assert_eq!(visible, [0, 1, 2, 36, 93]);
        assert!(format_plan_for_clipboard(&plans[0], 0, 126).contains("模拟分组 · 轮换推荐"));
        assert_eq!(plan_title(&plans[36]), Some("最均衡"));
    }
}
