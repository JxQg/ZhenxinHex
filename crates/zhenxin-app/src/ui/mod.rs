//! 桌面壳层组件模块（融合标题导航栏、左侧服务器玩家列表、右侧联动抽屉、底部状态栏及公共辅助）。

pub mod dock;
pub mod sidebar;
pub mod statusbar;
pub mod titlebar;

use crate::{state::RatingWork, theme::Palette};
use gpui::{div, px, Div, FontWeight, Hsla, ParentElement as _, Styled as _};
use zhenxin_core::ConfidenceLevel;

/// 返回置信度等级的中文标签与对应颜色。
pub fn confidence_badge(level: ConfidenceLevel, palette: Palette) -> (&'static str, Hsla) {
    match level {
        ConfidenceLevel::Provisional => ("暂定", palette.amber),
        ConfidenceLevel::Settling => ("定级中", palette.accent),
        ConfidenceLevel::Established => ("已定级", palette.green),
    }
}

/// 格式化对局时长（秒）为 `mm:ss`。
pub fn format_duration(secs: i32) -> String {
    let s = secs.max(0) as u32;
    format!("{:02}:{:02}", s / 60, s % 60)
}

/// 格式化毫秒时间戳为 `MM-DD HH:mm` 本地时间。
pub fn format_timestamp(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|dt| {
            dt.with_timezone(&chrono::Local)
                .format("%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "--:--".to_string())
}

/// 渲染指定字号的小型状态标签（徽章）。
pub fn badge_pill_sized(label: impl Into<String>, bg: Hsla, fg: Hsla, fs: f32) -> Div {
    let text = label.into();
    div()
        .px(px(6.0))
        .py(px(2.0))
        .rounded(px(4.0))
        .bg(bg)
        .text_size(px(fs))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .child(text)
}

pub(crate) fn rating_work_badge(work: RatingWork, palette: Palette, fs: f32) -> Div {
    let (bg, fg) = match work {
        RatingWork::Recalculating => (palette.accent_soft, palette.accent),
        RatingWork::Failed => (palette.red_soft, palette.red),
        RatingWork::AwaitingPublication => (palette.amber_soft, palette.amber),
    };
    badge_pill_sized(work.label(), bg, fg, fs)
}
