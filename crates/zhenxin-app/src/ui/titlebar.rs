//! 44px 融合无边框 Windows 标题导航栏组件。
//!
//! 复用 `gpui_kit::component::TitleBar` 的拖动、双击最大化及原生窗口控制按钮区域，
//! 左侧集成左侧栏折叠开关、Logo、离线快照徽章（仅离线时显示）与内联主导航标签，
//! 右侧集成紧凑搜索框、右侧抽屉折叠开关与明暗外观切换。

use crate::state::NavTab;
use crate::theme::Palette;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Icon, IconName, TitleBar};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    div, img, px, App, Div, ElementId, Entity, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, RenderImage, StatefulInteractiveElement as _, Styled as _,
    Window,
};
use std::sync::Arc;

/// 融合标题栏高度（px）。
pub const TITLEBAR_HEIGHT: f32 = 44.0;

fn nav_tabs(show_admin: bool) -> Vec<NavTab> {
    let mut tabs = vec![NavTab::Record, NavTab::Roster, NavTab::Room];
    if show_admin {
        tabs.push(NavTab::Admin);
    }
    tabs.push(NavTab::Settings);
    tabs
}

fn tb_icon_btn(
    id: impl Into<ElementId>,
    icon: IconName,
    active: bool,
    palette: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .w(px(26.0))
        .h(px(26.0))
        .rounded(px(4.0))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .bg(if active {
            palette.accent_soft
        } else {
            palette.bg_chrome
        })
        .border_1()
        .border_color(if active {
            palette.accent
        } else {
            palette.border
        })
        .text_color(if active {
            palette.accent
        } else {
            palette.text_secondary
        })
        .hover(move |s| s.bg(palette.bg_hover).text_color(palette.text_primary))
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .child(Icon::new(icon).size(px(14.0)))
}

/// 渲染 44px 融合标题导航栏。
#[allow(clippy::too_many_arguments)]
pub fn render_titlebar(
    app_icon: Option<&Arc<RenderImage>>,
    active_tab: NavTab,
    has_lobby: bool,
    show_admin: bool,
    search_input: &Entity<InputState>,
    rail_open: bool,
    dock_open: bool,
    palette: Palette,
    is_dark: bool,
    offline_badge: bool,
    on_select_tab: impl Fn(NavTab, &mut Window, &mut App) + Clone + 'static,
    on_toggle_rail: impl Fn(&mut Window, &mut App) + 'static,
    on_toggle_dock: impl Fn(&mut Window, &mut App) + 'static,
    on_toggle_theme: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let logo_el = if let Some(icon) = app_icon {
        img(icon.clone())
            .w(px(20.0))
            .h(px(20.0))
            .rounded(px(4.0))
            .into_any_element()
    } else {
        div()
            .w(px(20.0))
            .h(px(20.0))
            .rounded(px(4.0))
            .bg(palette.accent)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(11.0))
            .font_weight(FontWeight::BOLD)
            .text_color(palette.accent_fg)
            .child("Z")
            .into_any_element()
    };

    let nav_el: Div = div()
        .flex()
        .items_center()
        .h(px(TITLEBAR_HEIGHT))
        .gap(px(2.0))
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .children(nav_tabs(show_admin).into_iter().map(|tab| {
            let is_active = tab == active_tab;
            let show_dot = tab == NavTab::Room && has_lobby;
            let cb = on_select_tab.clone();
            div()
                .id(("tb-nav", tab as usize))
                .h_full()
                .px(px(10.0))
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
                .text_size(px(12.0))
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
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    cb(tab, window, cx);
                })
                .child(tab.label())
                .when(show_dot, |el| {
                    el.child(
                        div()
                            .w(px(6.0))
                            .h(px(6.0))
                            .rounded(px(3.0))
                            .bg(palette.green),
                    )
                })
                .when(tab == NavTab::Admin, |el| {
                    el.child(
                        div()
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(3.0))
                            .bg(palette.amber_soft)
                            .text_size(px(9.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.amber)
                            .child("核"),
                    )
                })
        }));

    TitleBar::new()
        .h(px(TITLEBAR_HEIGHT))
        .bg(palette.bg_chrome)
        .border_b_1()
        .border_color(palette.border)
        .text_color(palette.text_primary)
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .pl_1()
                .min_w_0()
                .child(tb_icon_btn(
                    "tb-rail-toggle",
                    if rail_open {
                        IconName::PanelLeftClose
                    } else {
                        IconName::PanelLeftOpen
                    },
                    rail_open,
                    palette,
                    on_toggle_rail,
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .flex_shrink_0()
                        .child(logo_el)
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(palette.text_primary)
                                .child("ZhenxinHex"),
                        )
                        .when(offline_badge, |el| {
                            el.child(
                                div()
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded(px(4.0))
                                    .bg(palette.amber_soft)
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(palette.amber)
                                    .child("离线快照"),
                            )
                        }),
                )
                .child(nav_el),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .pr_2()
                .flex_shrink_0()
                .occlude()
                .child(
                    div()
                        .id("tb-search-wrap")
                        .w(px(196.0))
                        .flex()
                        .items_center()
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(|_, _, cx| {
                            cx.stop_propagation();
                        })
                        .child(
                            Input::new(search_input)
                                .h(px(26.0))
                                .prefix(
                                    Icon::new(IconName::Search)
                                        .size(px(13.0))
                                        .text_color(palette.text_muted),
                                )
                                .cleanable(true),
                        ),
                )
                .child(tb_icon_btn(
                    "tb-dock-toggle",
                    if dock_open {
                        IconName::PanelRightClose
                    } else {
                        IconName::PanelRightOpen
                    },
                    dock_open,
                    palette,
                    on_toggle_dock,
                ))
                .child(tb_icon_btn(
                    "tb-theme-toggle",
                    if is_dark {
                        IconName::Sun
                    } else {
                        IconName::Moon
                    },
                    false,
                    palette,
                    on_toggle_theme,
                )),
        )
}
