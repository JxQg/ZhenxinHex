//! 38px 自定义无边框 Windows 标题栏组件。
//!
//! 复用 `gpui_kit::component::TitleBar` 的拖动、双击最大化及 Windows 原生最小化/最大化/关闭按钮区域，
//! 左侧放置 ZhenxinHex 六边形徽章与标题，中间为全局玩家检索框，右侧为明暗主题切换。

use crate::theme::Palette;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Icon, IconName, TitleBar};
use gpui_kit::{
    div, px, App, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window,
};

/// 标题栏高度（px）。
pub const TITLEBAR_HEIGHT: f32 = 38.0;

const APP_ICON_SVG: &[u8] = include_bytes!("../../assets/app-icon.svg");

/// 渲染 38px 自定义无边框标题栏。
pub fn render_titlebar(
    search_input: &Entity<InputState>,
    palette: Palette,
    is_dark: bool,
    offline_badge: bool,
    on_toggle_theme: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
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
                .gap_2()
                .pl_1()
                .child(Icon::default().data(APP_ICON_SVG).size(px(20.0)))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child("ZhenxinHex"),
                )
                .child(
                    div()
                        .px(px(6.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .bg(palette.accent_soft)
                        .text_size(px(10.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.accent)
                        .child(if offline_badge {
                            "离线快照"
                        } else {
                            "自定义内战"
                        }),
                ),
        )
        .child(
            div()
                .w(px(300.0))
                .max_w(px(360.0))
                .flex()
                .items_center()
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, window, _| {
                    window.prevent_default();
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
        .child(
            div()
                .flex()
                .items_center()
                .gap_1()
                .pr_2()
                .on_mouse_down(gpui_kit::MouseButton::Left, |_, window, _| {
                    window.prevent_default();
                })
                .child(
                    div()
                        .id("tb-theme-toggle")
                        .w(px(28.0))
                        .h(px(26.0))
                        .rounded(px(6.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .text_color(palette.text_secondary)
                        .hover(|s| s.bg(palette.bg_hover).text_color(palette.text_primary))
                        .on_click(move |_, window, cx| on_toggle_theme(window, cx))
                        .child(
                            Icon::new(if is_dark {
                                IconName::Sun
                            } else {
                                IconName::Moon
                            })
                            .size(px(14.0)),
                        ),
                ),
        )
}
