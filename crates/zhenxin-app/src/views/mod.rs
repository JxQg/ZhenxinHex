//! ZhenxinHex 各主视图模块与公共 UI 辅助组件。

pub mod match_detail;
pub mod record;
pub mod room;
pub mod roster;
pub mod settings;

use crate::theme::Palette;
use gpui_kit::{
    div, img, px, App, Div, ElementId, FontWeight, Hsla, InteractiveElement as _,
    ParentElement as _, RenderImage, Stateful, StatefulInteractiveElement as _, Styled as _,
    Window,
};
use image::Frame;
use std::rc::Rc;
use std::sync::Arc;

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
        .rounded(px(10.0))
        .p_4()
}

/// 统一的分区小标题。
pub fn section_title(title: impl Into<String>, palette: Palette) -> Div {
    div()
        .text_size(px(13.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(palette.text_primary)
        .child(title.into())
}

/// 统一的 KPI 指标块。
pub fn kpi_box(
    label: &'static str,
    value: impl Into<String>,
    value_color: Hsla,
    palette: Palette,
) -> Div {
    div()
        .flex_1()
        .min_w(px(96.0))
        .bg(palette.bg_elevated)
        .border_1()
        .border_color(palette.border)
        .rounded(px(8.0))
        .px_3()
        .py_2()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .child(label),
        )
        .child(
            div()
                .text_size(px(18.0))
                .font_weight(FontWeight::BOLD)
                .text_color(value_color)
                .child(value.into()),
        )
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
        .rounded(px(6.0))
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
