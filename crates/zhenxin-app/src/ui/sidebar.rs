//! 68px 紧凑型左侧图标导航栏组件。
//!
//! 提供四个核心视图切换：战绩、名单榜、分组、设置，以及选中态左侧强调条。

use crate::state::NavTab;
use crate::theme::Palette;
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    div, px, App, Div, FontWeight, InteractiveElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window,
};

/// 导航栏宽度（px）。
pub const SIDEBAR_WIDTH: f32 = 68.0;

fn nav_items() -> [(NavTab, IconName); 4] {
    [
        (NavTab::Record, IconName::LayoutDashboard),
        (NavTab::Roster, IconName::ChartPie),
        (NavTab::Room, IconName::CircleUser),
        (NavTab::Settings, IconName::Settings),
    ]
}

/// 渲染 68px 紧凑型左侧导航栏。
pub fn render_sidebar(
    active: NavTab,
    palette: Palette,
    has_lobby: bool,
    on_select: impl Fn(NavTab, &mut Window, &mut App) + Clone + 'static,
) -> Div {
    div()
        .w(px(SIDEBAR_WIDTH))
        .h_full()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .items_center()
        .py_3()
        .gap_2()
        .bg(palette.bg_chrome)
        .border_r_1()
        .border_color(palette.border)
        .children(nav_items().into_iter().map(|(tab, icon_name)| {
            let label = tab.label();
            let is_active = tab == active;
            let show_lobby_dot = tab == NavTab::Room && has_lobby;
            let callback = on_select.clone();
            let fg = if is_active {
                palette.accent
            } else {
                palette.text_secondary
            };
            let bg = if is_active {
                palette.accent_soft
            } else {
                palette.bg_chrome
            };

            div()
                .id(("nav-tab", tab as usize))
                .relative()
                .w(px(56.0))
                .h(px(54.0))
                .rounded(px(8.0))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_1()
                .cursor_pointer()
                .bg(bg)
                .text_color(fg)
                .when(!is_active, |el| {
                    el.hover(|s| s.bg(palette.bg_hover).text_color(palette.text_primary))
                })
                .on_click(move |_, window, cx| callback(tab, window, cx))
                .when(is_active, |el| {
                    el.child(
                        div()
                            .absolute()
                            .left(px(-6.0))
                            .top(px(12.0))
                            .w(px(3.0))
                            .h(px(30.0))
                            .rounded(px(2.0))
                            .bg(palette.accent),
                    )
                })
                .when(show_lobby_dot, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top(px(6.0))
                            .right(px(8.0))
                            .w(px(7.0))
                            .h(px(7.0))
                            .rounded(px(4.0))
                            .bg(palette.green),
                    )
                })
                .child(Icon::new(icon_name).text_color(fg))
                .child(
                    div()
                        .text_size(px(11.0))
                        .font_weight(if is_active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::NORMAL
                        })
                        .child(label),
                )
        }))
}
