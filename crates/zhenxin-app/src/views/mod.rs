//! ZhenxinHex 各主视图模块与公共 UI 辅助组件。

pub mod admin;
pub(crate) mod honors;
pub(crate) mod insights;
pub mod match_detail;
pub mod record;
pub mod room;
pub mod roster;
pub(crate) mod seasons;
pub mod settings;

use crate::theme::{DensityMetrics, Palette};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, img, px, relative, App, Div, ElementId, FontWeight, Hsla, InteractiveElement as _,
    ParentElement as _, RenderImage, Stateful, StatefulInteractiveElement as _, Styled as _,
    Window,
};
use image::Frame;
use std::rc::Rc;
use std::sync::Arc;
use zhenxin_core::{PlayerStats, StatSampleCounts};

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

/// 统一的卡片容器样式（随展示密度调整圆角与内边距）。
pub fn card(palette: Palette, density: DensityMetrics) -> Div {
    div()
        .bg(palette.bg_card)
        .border_1()
        .border_color(palette.border)
        .rounded(px(density.radius_lg))
        .p(px(density.pad_card))
}

/// 统一的分区小标题。
pub fn section_title(title: impl Into<String>, palette: Palette, density: DensityMetrics) -> Div {
    div()
        .text_size(px(density.fs_title))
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

/// 统一的操作按钮（自动响应舒适/紧凑密度与当前按钮主题色）。
#[allow(clippy::too_many_arguments)]
pub fn action_btn(
    id: impl Into<ElementId>,
    label: impl Into<String>,
    bg: Hsla,
    fg: Hsla,
    hover_bg: Hsla,
    border_color: Hsla,
    density: DensityMetrics,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(density.btn_px))
        .py(px(density.btn_py))
        .rounded(px(density.radius))
        .bg(bg)
        .border_1()
        .border_color(border_color)
        .text_size(px(density.fs_sm))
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

pub(super) fn sample_value(
    stats: &PlayerStats,
    count: impl FnOnce(&StatSampleCounts) -> usize,
    value: f64,
) -> Option<f64> {
    let samples = stats
        .sample_counts
        .as_ref()
        .map_or(stats.games_count, count);
    (samples > 0 && value.is_finite()).then_some(value)
}

pub(super) fn percent_text(value: Option<f64>, decimals: usize) -> String {
    value.map_or_else(|| "—".into(), |v| format!("{:.decimals$}%", v * 100.0))
}

fn kda_text(value: Option<f64>) -> String {
    value.map_or_else(|| "—".into(), |v| format!("{v:.2}"))
}

pub(super) fn kda_average_text(stats: &PlayerStats) -> String {
    kda_text(sample_value(stats, |c| c.kda, stats.kda))
}

fn five_dim_values(stats: &PlayerStats) -> [Option<f64>; 5] {
    [
        sample_value(stats, |c| c.kda, stats.kda),
        sample_value(stats, |c| c.participation, stats.avg_kill_participation),
        sample_value(stats, |c| c.damage, stats.avg_damage_share),
        sample_value(stats, |c| c.taken, stats.avg_damage_taken_share),
        sample_value(stats, |c| c.heal, stats.avg_heal_share),
    ]
}

/// 逐项显示服务端均值。缺样本时保留标签和「—」，不画成零值或用零补成闭合图形。
pub fn five_dim_bars(stats: &PlayerStats, palette: Palette, density: DensityMetrics) -> Div {
    let rows = [
        ("KDA", 5.0, palette.accent),
        ("参团率", 1.0, palette.blue),
        ("伤害占比", 0.40, palette.amber),
        ("承伤占比", 0.40, palette.red),
        ("治疗占比", 0.40, palette.green),
    ];
    let bar_h = if density.is_compact { 5.5 } else { 7.0 };
    let label_w = if density.is_compact { 50.0 } else { 58.0 };
    let val_w = if density.is_compact { 44.0 } else { 50.0 };

    div()
        .flex()
        .flex_col()
        .gap(px(if density.is_compact { 4.0 } else { 6.0 }))
        .child(
            div()
                .text_size(px(density.fs_xs))
                .font_weight(FontWeight::MEDIUM)
                .text_color(palette.text_muted)
                .child("五维表现均值"),
        )
        .children(rows.into_iter().zip(five_dim_values(stats)).map(
            |((label, scale, color), value)| {
                let value_text = if label == "KDA" {
                    kda_text(value)
                } else {
                    percent_text(value, 1)
                };
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(density.fs_xs))
                    .child(
                        div()
                            .w(px(label_w))
                            .flex_shrink_0()
                            .text_color(palette.text_secondary)
                            .child(label),
                    )
                    .child(div().flex_1().h(px(bar_h)).when_some(value, |el, value| {
                        let ratio = (value / scale).clamp(0.0, 1.0) as f32;
                        el.rounded(px(3.0))
                            .bg(palette.bg_elevated)
                            .border_1()
                            .border_color(palette.border)
                            .overflow_hidden()
                            .child(div().h_full().w(relative(ratio)).bg(color))
                    }))
                    .child(
                        div()
                            .w(px(val_w))
                            .flex_shrink_0()
                            .flex()
                            .justify_end()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if value.is_some() {
                                palette.text_primary
                            } else {
                                palette.text_muted
                            })
                            .child(value_text),
                    )
            },
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn five_dimensions_keep_missing_separate_from_real_zero() {
        let mut stats = PlayerStats {
            games_count: 8,
            kda: 2.0,
            avg_kill_participation: 0.6,
            avg_damage_share: 0.2,
            avg_damage_taken_share: 0.3,
            avg_heal_share: 0.0,
            ..Default::default()
        };
        assert_eq!(
            five_dim_values(&stats),
            [Some(2.0), Some(0.6), Some(0.2), Some(0.3), Some(0.0)]
        );
        stats.sample_counts = Some(StatSampleCounts {
            kda: 0,
            participation: 4,
            damage: 0,
            taken: 6,
            heal: 1,
            cs: 0,
            gold: 0,
            conversion: 0,
        });
        assert_eq!(
            five_dim_values(&stats),
            [None, Some(0.6), None, Some(0.3), Some(0.0)]
        );
        stats.sample_counts.as_mut().unwrap().heal = 0;
        assert_eq!(five_dim_values(&stats)[4], None);
        stats.sample_counts = None;
        stats.games_count = 0;
        assert_eq!(five_dim_values(&stats), [None; 5]);
    }
}
