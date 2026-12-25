//! ZhenxinHex 各主视图模块与公共 UI 辅助组件。

pub mod admin;
pub mod match_detail;
pub mod record;
pub mod room;
pub mod roster;
pub mod settings;

use crate::theme::Palette;
use gpui_kit::{
    div, img, px, relative, App, Div, ElementId, FontWeight, Hsla, InteractiveElement as _,
    ParentElement as _, RenderImage, Stateful, StatefulInteractiveElement as _, Styled as _,
    Window,
};
use image::Frame;
use std::rc::Rc;
use std::sync::Arc;
use zhenxin_core::PlayerStats;

pub type ActionCb = Rc<dyn Fn(&mut Window, &mut App)>;
pub type BoolCb = Rc<dyn Fn(bool, &mut Window, &mut App)>;
pub type BoolUsizeCb = Rc<dyn Fn(bool, usize, &mut Window, &mut App)>;
pub type I32Cb = Rc<dyn Fn(i32, &mut Window, &mut App)>;
pub type MatchKeyCb = Rc<dyn Fn(String, i64, &mut Window, &mut App)>;
pub type OptI32Cb = Rc<dyn Fn(Option<i32>, &mut Window, &mut App)>;
pub type OverrideCb = Rc<dyn Fn(String, i64, Option<bool>, &mut Window, &mut App)>;
pub type StrBoolCb = Rc<dyn Fn(String, bool, &mut Window, &mut App)>;
pub type StrCb = Rc<dyn Fn(String, &mut Window, &mut App)>;
pub type StrI8Cb = Rc<dyn Fn(String, i8, &mut Window, &mut App)>;
pub type StrI32Cb = Rc<dyn Fn(String, i32, &mut Window, &mut App)>;
pub type StrPairCb = Rc<dyn Fn(String, String, &mut Window, &mut App)>;
pub type UsizeCb = Rc<dyn Fn(usize, &mut Window, &mut App)>;

/// 统一的卡片容器样式。
pub fn card(palette: Palette) -> Div {
    div()
        .bg(palette.bg_card)
        .border_1()
        .border_color(palette.border)
        .rounded(px(4.0))
        .p(px(14.0))
}

/// 统一的分区小标题。
pub fn section_title(title: impl Into<String>, palette: Palette) -> Div {
    div()
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette.text_primary)
        .child(title.into())
}

/// 将 PNG 原始字节解码为 GPUI `RenderImage`（交换 R/B 通道以匹配 GPU BGRA 纹理顺序）。
pub fn decode_png_render_image(bytes: &[u8]) -> Option<Arc<RenderImage>> {
    let mut rgba = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .ok()?
        .into_rgba8();
    for px_chunk in rgba.as_chunks_mut::<4>().0 {
        px_chunk.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new(vec![Frame::new(rgba)])))
}

/// 统一的紧凑操作按钮（避免依赖外部变体扩展细节）。
pub fn action_btn(
    id: impl Into<ElementId>,
    label: impl Into<String>,
    bg: Hsla,
    fg: Hsla,
    hover_bg: Hsla,
    border_color: Hsla,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .px_3()
        .py(px(5.0))
        .rounded(px(4.0))
        .bg(bg)
        .border_1()
        .border_color(border_color)
        .text_size(px(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .gap_1()
        .hover(move |s| s.bg(hover_bg))
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(label.into())
}

/// 渲染英雄/装备/召唤师技能图标，未加载完成时显示占位方块。
pub fn asset_icon_slot(
    rendered: Option<&Arc<RenderImage>>,
    size_px: f32,
    radius_px: f32,
    fallback_text: impl Into<String>,
    palette: Palette,
) -> Div {
    let box_el = div()
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .rounded(px(radius_px))
        .overflow_hidden()
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .flex()
        .items_center()
        .justify_center();
    if let Some(image) = rendered {
        box_el.child(img(image.clone()).w(px(size_px)).h(px(size_px)))
    } else {
        box_el
            .text_size(px((size_px * 0.34).max(9.0)))
            .text_color(palette.text_muted)
            .child(fallback_text.into())
    }
}

/// 渲染横向五维表现对比条（KDA、参团率、伤害占比、承伤占比、治疗占比）。
pub fn five_dim_bars(stats: &PlayerStats, palette: Palette) -> Div {
    let rows = [
        (
            "KDA",
            stats.kda / 5.0,
            format!("{:.2}", stats.kda),
            palette.accent,
        ),
        (
            "参团率",
            stats.avg_kill_participation,
            format!("{:.1}%", stats.avg_kill_participation * 100.0),
            palette.blue,
        ),
        (
            "伤害占比",
            stats.avg_damage_share / 0.40,
            format!("{:.1}%", stats.avg_damage_share * 100.0),
            palette.amber,
        ),
        (
            "承伤占比",
            stats.avg_damage_taken_share / 0.40,
            format!("{:.1}%", stats.avg_damage_taken_share * 100.0),
            palette.red,
        ),
        (
            "治疗占比",
            stats.avg_heal_share / 0.40,
            format!("{:.1}%", stats.avg_heal_share * 100.0),
            palette.green,
        ),
    ];

    div()
        .flex()
        .flex_col()
        .gap(px(5.0))
        .child(
            div()
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_muted)
                .child("五维表现均值"),
        )
        .children(rows.into_iter().map(|(label, norm, value_text, color)| {
            let ratio = if !norm.is_finite() || norm <= 0.0 {
                0.0_f32
            } else {
                norm.clamp(0.04, 1.0) as f32
            };
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(11.0))
                .child(
                    div()
                        .w(px(50.0))
                        .flex_shrink_0()
                        .text_color(palette.text_secondary)
                        .child(label),
                )
                .child(
                    div()
                        .flex_1()
                        .h(px(6.0))
                        .rounded(px(2.0))
                        .bg(palette.bg_elevated)
                        .border_1()
                        .border_color(palette.border)
                        .overflow_hidden()
                        .child(div().h_full().w(relative(ratio)).bg(color)),
                )
                .child(
                    div()
                        .w(px(44.0))
                        .flex_shrink_0()
                        .flex()
                        .justify_end()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(palette.text_primary)
                        .child(value_text),
                )
        }))
}
