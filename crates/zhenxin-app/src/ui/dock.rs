//! 可拖拽调宽、可折叠右侧「多态联动抽屉」组件。
//!
//! 提供实时自定义房间识别与 LOL 好友一键添加两个页签。

use crate::community::{Community, RoomAction};
use crate::state::{DockTab, FriendSnapshot, RoomViewState};
use crate::theme::{DensityMetrics, Palette};
use crate::ui::badge_pill_sized;
use crate::views::{action_btn, ActionCb};
use gpui::component::scroll::ScrollableElement as _;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, px, App, Div, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window,
};
use std::collections::HashSet;
use std::rc::Rc;
use zhenxin_core::{
    LobbyMemberQuery, PlayerProfile, ResolvedLobbyMember, RoomInfo, RoomOfferReply, RoomPhase,
    RoomQueueEntry, RoomRest,
};

pub type DockTabCb = Rc<dyn Fn(DockTab, &mut Window, &mut App)>;
pub type DockFriendCb = Rc<dyn Fn(FriendSnapshot, &mut Window, &mut App)>;
pub type RoomActionCb = Rc<dyn Fn(RoomAction, &mut Window, &mut App)>;

/// 右侧抽屉交互回调集合。
pub struct DockCallbacks {
    pub on_room_action: RoomActionCb,
    pub on_select_tab: DockTabCb,
    pub on_refresh_room: ActionCb,
    pub on_go_room: ActionCb,
    pub on_refresh_friends: ActionCb,
    pub on_toggle_friends_all: ActionCb,
    pub on_add_friend: DockFriendCb,
}

/// 渲染可调宽右侧多态联动抽屉。
#[allow(clippy::too_many_arguments)]
pub fn render_dock(
    width: f32,
    active_tab: DockTab,
    room: &RoomViewState,
    insights: &crate::insights::Insights,
    roster_players: &[PlayerProfile],
    friends: &[FriendSnapshot],
    friends_loading: bool,
    friends_error: Option<&str>,
    friends_show_all: bool,
    lcu_connected: bool,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    pending_puuids: &HashSet<String>,
    search_keyword: &str,
    palette: Palette,
    density: DensityMetrics,
    community: &Community,
    cb: DockCallbacks,
) -> Div {
    let tabs = [DockTab::Room, DockTab::Friends];
    let has_offer = !community.unsupported
        && !community.me.is_empty()
        && community.directory.rooms.iter().any(|r| {
            r.online
                && r.queue.iter().any(|q| {
                    q.member.puuid == community.me && can_reply(q, community.server_now_ms())
                })
        });
    let header = div()
        .px_2()
        .pt(px(if density.is_compact { 5.0 } else { 7.0 }))
        .flex()
        .items_center()
        .gap(px(2.0))
        .border_b_1()
        .border_color(palette.border)
        .children(tabs.into_iter().map(|tab| {
            let is_active = tab == active_tab;
            let show_dot =
                tab == DockTab::Room && (has_offer || !resolved_room_members(room).is_empty());
            let on_tab = cb.on_select_tab.clone();
            div()
                .id(("dock-tab", tab as usize))
                .px(px(if density.is_compact { 9.0 } else { 11.0 }))
                .py(px(if density.is_compact { 6.0 } else { 7.0 }))
                .flex()
                .items_center()
                .gap(px(5.0))
                .cursor_pointer()
                .border_b_2()
                .border_color(if is_active {
                    palette.accent
                } else {
                    palette.bg_chrome
                })
                .text_size(px(density.fs_sm))
                .font_weight(if is_active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if is_active {
                    palette.accent
                } else {
                    palette.text_secondary
                })
                .when(!is_active, |el| {
                    el.hover(|s| s.bg(palette.bg_hover).text_color(palette.text_primary))
                })
                .on_click(move |_, w, cx| on_tab(tab, w, cx))
                .child(tab.label())
                .when(show_dot, |el| {
                    el.child(
                        div()
                            .w(px(6.0))
                            .h(px(6.0))
                            .rounded(px(3.0))
                            .bg(if has_offer {
                                palette.amber
                            } else {
                                palette.green
                            }),
                    )
                })
        }));

    let body: Div = match active_tab {
        DockTab::Room => div()
            .flex()
            .flex_col()
            .gap(px(density.gap))
            .child(render_room_pane(
                room,
                insights,
                palette,
                density,
                cb.on_refresh_room,
                cb.on_go_room,
            ))
            .child(directory(community, palette, density, &cb.on_room_action)),
        DockTab::Friends => render_friends_pane(
            roster_players,
            friends,
            friends_loading,
            friends_error,
            friends_show_all,
            lcu_connected,
            can_add_member,
            enrolling_puuids,
            pending_puuids,
            search_keyword,
            palette,
            density,
            cb.on_refresh_friends,
            cb.on_toggle_friends_all,
            cb.on_add_friend,
        ),
    };

    div()
        .w(px(width))
        .h_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .bg(palette.bg_chrome)
        .border_l_1()
        .border_color(palette.border)
        .child(header)
        .child(
            div()
                .flex_1()
                .min_h_0()
                .overflow_y_scrollbar()
                .p(px(if density.is_compact { 10.0 } else { 12.0 }))
                .child(body),
        )
}

fn resolved_room_members(room: &RoomViewState) -> &[ResolvedLobbyMember] {
    if room.in_custom_lobby
        && !room.resolving
        && room.live_error.is_none()
        && room.live_publication.is_some()
    {
        &room.live_members
    } else {
        &[]
    }
}

fn render_room_pane(
    room: &RoomViewState,
    insights: &crate::insights::Insights,
    palette: Palette,
    density: DensityMetrics,
    on_refresh: ActionCb,
    on_go_room: ActionCb,
) -> Div {
    let members = resolved_room_members(room);
    let status_text = if room.live_error.is_some() {
        "房间识别失败"
    } else if room.resolving {
        "正在识别房间…"
    } else if room.in_custom_lobby && members.is_empty() {
        "房间成员尚未确认"
    } else if room.in_custom_lobby {
        "自定义房间已连接"
    } else {
        "未检测到自定义房间"
    };
    let status_color = if room.live_error.is_some() {
        palette.amber
    } else if !members.is_empty() {
        palette.green
    } else {
        palette.text_muted
    };
    let sub_fs = (density.fs_xs - 0.5).max(10.5);

    let header = div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap_2()
        .text_size(px(density.fs_sm))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(status_color)
                        .child(status_text),
                )
                .when(!members.is_empty(), |el| {
                    el.child(
                        div()
                            .text_color(palette.text_secondary)
                            .child(format!("{}/10", members.len())),
                    )
                }),
        )
        .child(action_btn(
            "dock-room-refresh",
            if room.resolving {
                "检测中"
            } else {
                "刷新"
            },
            palette.bg_elevated,
            palette.text_secondary,
            palette.bg_hover,
            palette.border,
            density,
            move |w, cx| on_refresh(w, cx),
        ));

    let list = if members.is_empty() {
        div()
            .p(px(density.pad_card))
            .rounded(px(density.radius))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_card)
            .text_size(px(density.fs_sm))
            .text_color(palette.text_muted)
            .child(
                room.live_error
                    .as_deref()
                    .unwrap_or(if room.resolving {
                        "正在等待服务端确认成员与能力分。"
                    } else if room.in_custom_lobby {
                        "服务端暂无已识别的参赛成员。"
                    } else {
                        "进入 LOL 自定义房间后会自动识别成员，也可前往房间分队手动选人。"
                    })
                    .to_owned(),
            )
    } else {
        div()
            .rounded(px(density.radius))
            .border_1()
            .border_color(palette.border)
            .bg(palette.bg_card)
            .overflow_hidden()
            .children(members.iter().enumerate().map(|(i, m)| {
                let row = div()
                    .px(px(10.0))
                    .py(px(if density.is_compact { 6.0 } else { 8.0 }))
                    .when(i > 0, |el| el.border_t_1().border_color(palette.border))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .text_size(px(density.fs_sm))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .text_color(palette.text_primary)
                                    .truncate()
                                    .child(m.display_name.clone()),
                            )
                            .when(!m.is_roster_member, |el| {
                                el.child(badge_pill_sized(
                                    "访客",
                                    palette.amber_soft,
                                    palette.amber,
                                    sub_fs,
                                ))
                            }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(palette.text_secondary)
                            .child(format!("{} 分", m.score)),
                    );
                crate::views::insights::with_matchup(
                    row,
                    insights.peer(&RoomViewState::member_key(m), m.is_roster_member),
                    palette,
                    density,
                )
            }))
    };

    div()
        .flex()
        .flex_col()
        .gap(px(density.gap))
        .child(header)
        .child(list)
        .child(action_btn(
            "dock-go-room",
            "前往房间分队",
            palette.accent,
            palette.accent_fg,
            palette.accent_hover,
            palette.accent,
            density,
            move |w, cx| on_go_room(w, cx),
        ))
}

fn account(m: &LobbyMemberQuery) -> String {
    if m.game_name.is_empty() {
        "未命名玩家".into()
    } else if m.tag_line.is_empty() {
        m.game_name.clone()
    } else {
        format!("{}#{}", m.game_name, m.tag_line)
    }
}

fn ordered_rooms<'a>(rooms: &'a [RoomInfo], current: Option<&str>) -> Vec<&'a RoomInfo> {
    let mut rooms: Vec<_> = rooms.iter().collect();
    rooms.sort_by_key(|r| Some(r.id.as_str()) != current);
    rooms
}

fn can_reply(entry: &RoomQueueEntry, now: i64) -> bool {
    entry.offer_id.is_some() && !entry.accepted && entry.expires_at > now
}

fn queue_status(entry: &RoomQueueEntry, now: i64) -> String {
    if entry.offer_id.is_none() {
        return "等待中".into();
    }
    let ms = entry.expires_at.saturating_sub(now);
    if ms <= 0 {
        return "已超时".into();
    }
    let label = if entry.accepted {
        "已确认，请入座"
    } else {
        "待确认"
    };
    format!("{label} · {} 秒", 1 + (ms - 1) / 1000)
}

fn seated(room: &RoomInfo, me: &str) -> bool {
    !me.is_empty() && room.snapshot.members.iter().any(|m| m.puuid == me)
}

fn has_open_slot(room: &RoomInfo) -> bool {
    let reserved = room.queue.iter().filter(|q| q.offer_id.is_some()).count();
    room.online
        && room.snapshot.phase == RoomPhase::Lobby
        && room.snapshot.members.len() + room.held.len() + reserved < 10
        && room.queue.iter().any(|q| q.offer_id.is_none())
}

fn line() -> Div {
    div().flex().items_center().flex_wrap().gap_1()
}

#[derive(Clone, Copy)]
struct DirectoryUi<'a> {
    palette: Palette,
    density: DensityMetrics,
    action: &'a RoomActionCb,
    now: i64,
    queued: bool,
}

impl DirectoryUi<'_> {
    fn button(
        self,
        id: String,
        label: &'static str,
        action: impl Fn() -> RoomAction + 'static,
    ) -> impl IntoElement {
        let cb = self.action.clone();
        div()
            .id(id)
            .px_2()
            .py_1()
            .rounded(px(self.density.radius))
            .bg(self.palette.bg_elevated)
            .text_color(self.palette.accent)
            .cursor_pointer()
            .hover(move |s| s.bg(self.palette.bg_hover))
            .on_click(move |_, w, cx| cb(action(), w, cx))
            .child(label)
    }

    fn room(self, room: &RoomInfo, c: &Community) -> Div {
        let p = self.palette;
        let id = &room.id;
        let snap = &room.snapshot;
        let current = c.current_id.as_ref() == Some(id);
        let host = current && c.is_host;
        let playing = seated(room, &c.me);
        let holding = room.held.contains(&c.me);
        let expanded = c.expanded.as_ref() == Some(id);
        let phase = match snap.phase {
            RoomPhase::Lobby => "大厅",
            RoomPhase::Selecting => "选人中",
            RoomPhase::InGame => "对局中",
            RoomPhase::Returning => "结算中",
        };
        let mine = room
            .queue
            .iter()
            .enumerate()
            .find(|(_, q)| !c.me.is_empty() && q.member.puuid == c.me);
        let mut actions = line();
        if let Some((index, q)) = mine {
            actions = actions.child(div().text_color(p.accent).child(format!(
                "我排第 {} · {}",
                index + 1,
                queue_status(q, self.now)
            )));
        }
        if room.online && !c.me.is_empty() {
            if let Some((_, q)) = mine {
                if let Some(offer) = q.offer_id.as_ref().filter(|_| can_reply(q, self.now)) {
                    for (accept, label) in [(true, "确认补位"), (false, "拒绝")] {
                        let target = id.clone();
                        let offer_id = offer.clone();
                        actions = actions.child(self.button(
                            format!("reply-{accept}-{id}"),
                            label,
                            move || {
                                RoomAction::Reply(
                                    target.clone(),
                                    RoomOfferReply {
                                        offer_id: offer_id.clone(),
                                        accept,
                                    },
                                )
                            },
                        ));
                    }
                }
                let target = id.clone();
                actions =
                    actions.child(self.button(format!("leave-{id}"), "退出候补", move || {
                        RoomAction::Leave(target.clone())
                    }));
            } else if !playing && !holding && !host && !self.queued {
                let target = id.clone();
                actions =
                    actions.child(self.button(format!("join-{id}"), "加入候补", move || {
                        RoomAction::Join(target.clone())
                    }));
            }
            if playing || holding {
                actions = actions.child(self.rest(room, &c.me, true));
            }
            if host && has_open_slot(room) {
                let target = id.clone();
                actions =
                    actions.child(self.button(format!("call-{id}"), "按序补齐", move || {
                        RoomAction::Call(target.clone())
                    }));
            }
        }
        if host {
            let target = id.clone();
            actions =
                actions.child(self.button(format!("close-{id}"), "关闭发布", move || {
                    RoomAction::Close(target.clone())
                }));
        }
        let target = id.clone();
        let mut panel = div()
            .flex()
            .flex_col()
            .gap_1()
            .p_2()
            .rounded(px(self.density.radius))
            .border_1()
            .border_color(if current { p.accent } else { p.border })
            .bg(p.bg_card)
            .child(
                div()
                    .text_color(p.text_primary)
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(if snap.name.trim().is_empty() {
                        format!("{} 的房间", account(&room.host))
                    } else {
                        snap.name.clone()
                    }),
            )
            .child(
                line()
                    .when(current, |el| {
                        el.child(badge_pill_sized(
                            if host { "我的房间" } else { "我在这里" },
                            p.accent_soft,
                            p.accent,
                            self.density.fs_xs,
                        ))
                    })
                    .child(phase)
                    .when(!room.online, |el| {
                        el.child(div().text_color(p.amber).child("房主离线"))
                    })
                    .child(format!("{}/10", snap.members.len()))
                    .child(format!("观战 {}", snap.spectators.len()))
                    .when(!room.held.is_empty(), |el| {
                        el.child(format!("保留 {}", room.held.len()))
                    })
                    .child(format!("排队 {}", room.queue.len())),
            )
            .child(
                line()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(format!("房主 {}", account(&room.host))),
                    )
                    .child(self.button(
                        format!("expand-{id}"),
                        if expanded { "收起" } else { "详情" },
                        move || RoomAction::Expand(target.clone()),
                    )),
            )
            .child(actions);
        if expanded {
            for (label, people, player) in [
                ("参赛", &snap.members, true),
                ("观战", &snap.spectators, false),
            ] {
                panel = panel.child(
                    div()
                        .pt_1()
                        .text_color(p.text_muted)
                        .child(format!("{label} · {}", people.len())),
                );
                for member in people {
                    let me = !c.me.is_empty() && member.puuid == c.me;
                    let held = room.held.contains(&member.puuid);
                    panel = panel.child(
                        line()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(if me { p.accent } else { p.text_primary })
                                    .child(account(member)),
                            )
                            .when(player && room.resting.contains(&member.puuid), |el| {
                                el.child(div().text_color(p.amber).child("下局休息"))
                            })
                            .when(held, |el| {
                                el.child(div().text_color(p.amber).child("保留席位"))
                            })
                            .when(
                                (player || held)
                                    && host
                                    && room.online
                                    && !me
                                    && !member.puuid.is_empty(),
                                |el| el.child(self.rest(room, &member.puuid, false)),
                            ),
                    );
                }
            }
            panel = panel
                .child(
                    div()
                        .pt_1()
                        .text_color(p.text_muted)
                        .child(format!("候补顺序 · {}", room.queue.len())),
                )
                .children(room.queue.iter().enumerate().map(|(i, q)| {
                    line()
                        .child(div().flex_1().min_w_0().truncate().child(format!(
                            "{}. {}",
                            i + 1,
                            account(&q.member)
                        )))
                        .child(queue_status(q, self.now))
                }));
        }
        panel
    }

    fn rest(self, room: &RoomInfo, puuid: &str, me: bool) -> impl IntoElement {
        let resting = !room.resting.iter().any(|s| s == puuid);
        let label = if room.held.iter().any(|id| id == puuid) {
            "释放席位"
        } else {
            match (resting, me) {
                (false, _) => "取消休息",
                (true, true) => "下局休息",
                (true, false) => "指定休息",
            }
        };
        let id = room.id.clone();
        let round = room.round;
        let puuid = puuid.to_owned();
        self.button(format!("rest-{id}-{puuid}"), label, move || {
            RoomAction::Rest(
                id.clone(),
                RoomRest {
                    puuid: puuid.clone(),
                    resting,
                    round,
                },
            )
        })
    }
}

// 仅在可见的补位倒计时期间重绘，不额外请求服务端。
#[derive(IntoElement)]
struct QueueTick;

impl gpui::RenderOnce for QueueTick {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        window.use_state(cx, |_, cx| {
            cx.spawn(async move |this, cx| loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(1))
                    .await;
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            })
        });
        div().h(px(0.0))
    }
}

fn directory(c: &Community, p: Palette, d: DensityMetrics, action: &RoomActionCb) -> Div {
    let ui = DirectoryUi {
        palette: p,
        density: d,
        action,
        now: c.server_now_ms(),
        queued: !c.me.is_empty()
            && c.directory
                .rooms
                .iter()
                .any(|r| r.queue.iter().any(|q| q.member.puuid == c.me)),
    };
    let mut body = div()
        .flex()
        .flex_col()
        .gap_2()
        .text_size(px(d.fs_xs))
        .text_color(p.text_secondary)
        .child(
            line()
                .justify_between()
                .child(
                    div()
                        .text_size(px(d.fs_sm))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("同服房间"),
                )
                .child(ui.button("directory-refresh".into(), "刷新列表", || {
                    RoomAction::Refresh
                })),
        );
    if c.unsupported {
        return body.child("当前服务器不支持同服房间");
    }
    if let Some(error) = &c.error {
        body = body.child(div().text_color(p.amber).child(error.clone()));
    } else if c.directory.rooms.is_empty() {
        body = body.child("暂无已发布房间");
    }
    let rooms = ordered_rooms(&c.directory.rooms, c.current_id.as_deref());
    let ticking = rooms.iter().any(|r| {
        r.queue.iter().any(|q| {
            q.offer_id.is_some()
                && q.expires_at > ui.now
                && (c.expanded.as_ref() == Some(&r.id)
                    || (!c.me.is_empty() && q.member.puuid == c.me))
        })
    });
    body.when(ticking, |el| el.child(QueueTick))
        .children(rooms.into_iter().map(|r| ui.room(r, c)))
}

const FRIENDS_INITIAL_LIMIT: usize = 60;

#[allow(clippy::too_many_arguments)]
fn render_friends_pane(
    roster_players: &[PlayerProfile],
    friends: &[FriendSnapshot],
    friends_loading: bool,
    friends_error: Option<&str>,
    friends_show_all: bool,
    lcu_connected: bool,
    can_add_member: bool,
    enrolling_puuids: &HashSet<String>,
    pending_puuids: &HashSet<String>,
    search_keyword: &str,
    palette: Palette,
    density: DensityMetrics,
    on_refresh: ActionCb,
    on_toggle_show_all: ActionCb,
    on_add_friend: DockFriendCb,
) -> Div {
    let kw = search_keyword.trim().to_lowercase();
    let roster_puuids: HashSet<&str> = roster_players
        .iter()
        .flat_map(|p| p.accounts.iter().map(|a| a.puuid.as_str()))
        .filter(|s| !s.is_empty())
        .collect();
    let filtered: Vec<&FriendSnapshot> = friends
        .iter()
        .filter(|f| {
            if kw.is_empty() {
                return true;
            }
            f.full_name().to_lowercase().contains(&kw)
                || f.display_name.to_lowercase().contains(&kw)
                || f.group_name.to_lowercase().contains(&kw)
        })
        .collect();

    let total_filtered = filtered.len();
    let limit = if friends_show_all {
        total_filtered
    } else {
        FRIENDS_INITIAL_LIMIT
    };
    let shown_count = total_filtered.min(limit);
    let count_label = if shown_count < total_filtered {
        format!("显示 {shown_count} / {total_filtered} 人")
    } else {
        format!("{total_filtered} 人")
    };
    let sub_fs = (density.fs_xs - 0.5).max(10.5);

    let header = div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .text_size(px(density.fs_sm))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_primary)
                        .child("LOL 好友"),
                )
                .child(div().text_color(palette.text_muted).child(count_label)),
        )
        .child(action_btn(
            "dock-friends-refresh",
            if friends_loading {
                "读取中"
            } else {
                "刷新"
            },
            palette.bg_elevated,
            palette.text_secondary,
            palette.bg_hover,
            palette.border,
            density,
            move |w, cx| {
                if !friends_loading {
                    on_refresh(w, cx);
                }
            },
        ));

    let mut container = div()
        .flex()
        .flex_col()
        .gap(px(density.gap_sm))
        .child(header);
    if let Some(err) = friends_error {
        container = container.child(
            div()
                .text_size(px(density.fs_xs))
                .text_color(palette.red)
                .child(err.to_string()),
        );
    }
    if filtered.is_empty() {
        let tip = if friends_loading {
            "正在读取 LOL 好友列表..."
        } else if !lcu_connected {
            "连接 LOL 客户端后可读取好友列表并一键添加。"
        } else if friends.is_empty() {
            "未读取到好友，点击「刷新」重试。"
        } else {
            "无匹配的好友。"
        };
        return container.child(
            div()
                .p(px(density.pad_card))
                .rounded(px(density.radius))
                .border_1()
                .border_color(palette.border)
                .bg(palette.bg_card)
                .text_size(px(density.fs_sm))
                .text_color(palette.text_muted)
                .child(tip),
        );
    }

    let list = div().flex().flex_col().gap(px(density.gap_sm)).children(
        filtered.into_iter().take(limit).enumerate().map(|(fi, f)| {
            let in_roster = roster_puuids.contains(f.puuid.as_str());
            let is_enrolling = enrolling_puuids.contains(f.puuid.as_str());
            let is_pending = pending_puuids.contains(f.puuid.trim());
            let status_color = match f.availability.as_str() {
                "chat" => palette.green,
                "dnd" => palette.amber,
                "away" | "mobile" => palette.text_secondary,
                _ => palette.text_muted,
            };
            let friend_clone = f.clone();
            let on_add = on_add_friend.clone();
            div()
                .id(("dock-friend-item", fi))
                .px(px(10.0))
                .py(px(if density.is_compact { 6.0 } else { 8.0 }))
                .rounded(px(density.radius))
                .border_1()
                .border_color(palette.border)
                .bg(palette.bg_card)
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .child(
                            div()
                                .text_size(px(density.fs_sm))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(palette.text_primary)
                                .truncate()
                                .child(f.full_name()),
                        )
                        .child(
                            div()
                                .text_size(px(sub_fs))
                                .text_color(status_color)
                                .child(f.availability_label()),
                        ),
                )
                .child(if in_roster {
                    badge_pill_sized("已在名单", palette.bg_elevated, palette.text_muted, sub_fs)
                        .into_any_element()
                } else if is_enrolling {
                    badge_pill_sized("加入中...", palette.accent_soft, palette.accent, sub_fs)
                        .into_any_element()
                } else if is_pending {
                    badge_pill_sized("待发布", palette.amber_soft, palette.amber, sub_fs)
                        .into_any_element()
                } else if can_add_member && !f.puuid.trim().is_empty() {
                    action_btn(
                        ("dock-friend-add", fi),
                        "+ 添加",
                        palette.accent_soft,
                        palette.accent,
                        palette.bg_hover,
                        palette.accent,
                        density,
                        move |w, cx| on_add(friend_clone.clone(), w, cx),
                    )
                    .into_any_element()
                } else if f.puuid.trim().is_empty() {
                    badge_pill_sized(
                        "缺少账号标识",
                        palette.bg_elevated,
                        palette.text_muted,
                        sub_fs,
                    )
                    .into_any_element()
                } else {
                    badge_pill_sized("只读", palette.bg_elevated, palette.text_muted, sub_fs)
                        .into_any_element()
                })
        }),
    );

    container = container.child(list);
    if total_filtered > FRIENDS_INITIAL_LIMIT {
        let btn_label = if friends_show_all {
            format!("收起至前 {FRIENDS_INITIAL_LIMIT} 人")
        } else {
            format!("展开全部（共 {total_filtered} 人）")
        };
        container = container.child(action_btn(
            "dock-friends-toggle-all",
            btn_label,
            palette.bg_elevated,
            palette.text_secondary,
            palette.bg_hover,
            palette.border,
            density,
            move |w, cx| on_toggle_show_all(w, cx),
        ));
    }
    container
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_room_first_and_other_rooms_keep_server_order() {
        let rooms = ["a", "b", "c"].map(|id| RoomInfo {
            id: id.into(),
            ..Default::default()
        });
        let ids = |current: Option<&str>| {
            ordered_rooms(&rooms, current)
                .into_iter()
                .map(|r| r.id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(Some("b")), ["b", "a", "c"]);
        assert_eq!(ids(None), ["a", "b", "c"]);
    }

    #[test]
    fn only_actual_participants_are_seated() {
        let mut room = RoomInfo::default();
        room.snapshot.members.push(LobbyMemberQuery {
            puuid: "p".into(),
            ..Default::default()
        });
        room.snapshot.spectators.push(LobbyMemberQuery {
            puuid: "s".into(),
            ..Default::default()
        });
        assert!(seated(&room, "p"));
        assert!(!seated(&room, "s"));
        assert!(!seated(&room, ""));
    }

    #[test]
    fn only_open_lobby_seats_can_be_offered() {
        let mut room = RoomInfo {
            online: true,
            ..Default::default()
        };
        room.snapshot.members.resize(9, LobbyMemberQuery::default());
        room.queue.push(RoomQueueEntry::default());
        assert!(has_open_slot(&room));
        room.snapshot.phase = RoomPhase::InGame;
        assert!(!has_open_slot(&room));
        room.snapshot.phase = RoomPhase::Lobby;
        room.queue.push(RoomQueueEntry {
            offer_id: Some("o".into()),
            ..Default::default()
        });
        assert!(!has_open_slot(&room));
        room.queue.pop();
        room.snapshot.members.push(LobbyMemberQuery::default());
        room.resting.push("p".into());
        assert!(!has_open_slot(&room));
    }

    #[test]
    fn offer_deadline_uses_server_clock_and_rounds_up() {
        let mut entry = RoomQueueEntry::default();
        assert_eq!(queue_status(&entry, 0), "等待中");
        assert!(!can_reply(&entry, 0));
        entry.offer_id = Some("o".into());
        entry.expires_at = 2001;
        assert_eq!(queue_status(&entry, 1000), "待确认 · 2 秒");
        assert!(can_reply(&entry, 2000));
        assert_eq!(queue_status(&entry, 2001), "已超时");
        assert!(!can_reply(&entry, 2001));
        entry.accepted = true;
        assert_eq!(queue_status(&entry, 2000), "已确认，请入座 · 1 秒");
        assert!(!can_reply(&entry, 2000));
    }
    use crate::state::RosterPublication;

    #[test]
    fn only_current_resolved_lobby_members_are_displayed() {
        let guest = ResolvedLobbyMember {
            score: 1498,
            ..Default::default()
        };
        let mut room = RoomViewState {
            in_custom_lobby: true,
            live_members: vec![guest.clone()],
            ..Default::default()
        };
        assert!(resolved_room_members(&room).is_empty());
        room.live_publication = Some(RosterPublication {
            run_id: "r1".into(),
            season_id: None,
            rule_version: "rating-v2".into(),
            roster_revision: 1,
        });
        assert_eq!(resolved_room_members(&room), &[guest]);
        room.resolving = true;
        assert!(resolved_room_members(&room).is_empty());
        room.resolving = false;
        room.live_error = Some("未确认房间".into());
        assert!(resolved_room_members(&room).is_empty());
        room.live_error = None;
        room.in_custom_lobby = false;
        assert!(resolved_room_members(&room).is_empty());
    }
}
