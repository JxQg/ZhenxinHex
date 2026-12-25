//! 融合无边框 Windows 标题导航栏组件。
//!
//! 复用 `gpui::component::TitleBar` 的拖动、双击最大化及原生窗口控制按钮区域。
//! 左侧顺序严格为：Logo + 应用名（+ 离线快照徽章）→ 左侧边栏收起按钮 → 主导航标签；
//! 右侧保留右侧抽屉折叠开关与明暗外观切换（搜索框已下沉至服务器玩家列表与排行榜）。

use crate::config::ThemePreference;
use crate::state::NavTab;
use crate::theme::{DensityMetrics, Palette};
use gpui::component::tooltip::Tooltip;
use gpui::component::{Icon, IconName, TitleBar};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, img, px, App, Div, ElementId, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, RenderImage, StatefulInteractiveElement as _, Styled as _,
    Window,
};
use gpui_rsx::rsx;
use std::sync::Arc;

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
    tip: Option<&'static str>,
    palette: Palette,
    density: DensityMetrics,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let btn_size = if density.is_compact { 26.0 } else { 30.0 };
    let icon_size = if density.is_compact { 14.0 } else { 15.0 };
    div()
        .id(id)
        .w(px(btn_size))
        .h(px(btn_size))
        .rounded(px(density.radius))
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
        .when_some(tip, |el, text| {
            el.tooltip(move |window, cx| Tooltip::new(text).build(window, cx))
        })
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .child(Icon::new(icon).size(px(icon_size)))
}

/// 渲染融合标题导航栏（舒适 48px / 紧凑 42px）。
#[allow(clippy::too_many_arguments)]
pub fn render_titlebar(
    app_icon: Option<&Arc<RenderImage>>,
    active_tab: NavTab,
    has_lobby: bool,
    show_admin: bool,
    rail_open: bool,
    dock_open: bool,
    palette: Palette,
    density: DensityMetrics,
    theme_pref: ThemePreference,
    is_dark: bool,
    offline_badge: bool,
    on_select_tab: impl Fn(NavTab, &mut Window, &mut App) + Clone + 'static,
    on_toggle_rail: impl Fn(&mut Window, &mut App) + 'static,
    on_toggle_dock: impl Fn(&mut Window, &mut App) + 'static,
    on_toggle_theme: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let logo_size = if density.is_compact { 20.0 } else { 22.0 };
    let logo_el = if let Some(icon) = app_icon {
        img(icon.clone())
            .w(px(logo_size))
            .h(px(logo_size))
            .rounded(px(density.radius))
            .into_any_element()
    } else {
        div()
            .w(px(logo_size))
            .h(px(logo_size))
            .rounded(px(density.radius))
            .bg(palette.accent)
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(density.fs_xs))
            .font_weight(FontWeight::BOLD)
            .text_color(palette.accent_fg)
            .child("Z")
            .into_any_element()
    };

    let nav_px = if density.is_compact { 10.0 } else { 12.0 };
    let nav_el: Div = div()
        .flex()
        .items_center()
        .h(px(density.titlebar_h))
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
                .px(px(nav_px))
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
                            .text_size(px((density.fs_xs - 1.5).max(9.5)))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.amber)
                            .child("核"),
                    )
                })
        }));

    let rail_toggle = tb_icon_btn(
        "tb-rail-toggle",
        if rail_open {
            IconName::PanelLeftClose
        } else {
            IconName::PanelLeftOpen
        },
        rail_open,
        Some(if rail_open {
            "收起左侧玩家列表"
        } else {
            "展开左侧玩家列表"
        }),
        palette,
        density,
        on_toggle_rail,
    );
    let dock_toggle = tb_icon_btn(
        "tb-dock-toggle",
        if dock_open {
            IconName::PanelRightClose
        } else {
            IconName::PanelRightOpen
        },
        dock_open,
        Some(if dock_open {
            "收起右侧房间与好友栏"
        } else {
            "展开右侧房间与好友栏"
        }),
        palette,
        density,
        on_toggle_dock,
    );
    let (theme_icon, theme_tip, theme_active) = match theme_pref {
        ThemePreference::System => (
            IconName::Palette,
            if is_dark {
                "外观：跟随系统（当前深色，点击切换为浅色）"
            } else {
                "外观：跟随系统（当前浅色，点击切换为浅色）"
            },
            true,
        ),
        ThemePreference::Light => (IconName::Sun, "外观：浅色（点击切换为深色）", false),
        ThemePreference::Dark => (IconName::Moon, "外观：深色（点击切换为跟随系统）", false),
    };
    let theme_toggle = tb_icon_btn(
        "tb-theme-toggle",
        theme_icon,
        theme_active,
        Some(theme_tip),
        palette,
        density,
        on_toggle_theme,
    );

    let brand = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .flex_shrink_0()
        .child(logo_el)
        .child(
            div()
                .text_size(px(density.fs_base))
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
                    .text_size(px((density.fs_xs - 1.0).max(10.0)))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(palette.amber)
                    .child("离线快照"),
            )
        });

    let left_group = rsx! {
        <div class="flex items-center min-w-0" gap={px(10.0)} pl={px(8.0)}>
            {brand}
            {rail_toggle}
            <div w={px(1.0)} h={px(16.0)} bg={palette.border} />
            {nav_el}
        </div>
    };

    let right_group = rsx! {
        <div class="flex items-center flex-shrink-0" gap={px(6.0)} pr={px(8.0)} occlude>
            {dock_toggle}
            {theme_toggle}
        </div>
    };

    TitleBar::new()
        .h(px(density.titlebar_h))
        .bg(palette.bg_chrome)
        .border_b_1()
        .border_color(palette.border)
        .text_color(palette.text_primary)
        .child(left_group)
        .child(right_group)
}
