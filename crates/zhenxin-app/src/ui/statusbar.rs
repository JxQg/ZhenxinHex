//! Windows 自定义底部状态栏组件。
//!
//! 复用 `gpui::component::status_bar::StatusBar`，分三区展示：
//! 左侧 LCU 连接状态与游戏阶段；中间同步进度或最近同步时间；
//! 右侧自建服务端状态、角色徽章（Member/Admin）与快捷操作按钮。

use crate::state::{LcuStatus, ServerStatus, SyncStatus};
use crate::theme::{DensityMetrics, Palette};
use chrono::{DateTime, Local};
use gpui::component::status_bar::StatusBar;
use gpui::component::{Icon, IconName};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, px, App, FontWeight, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window,
};

/// 格式化 Unix 秒时间戳为 `HH:mm:ss` 本地时间。
pub fn format_clock(ts: i64) -> String {
    DateTime::from_timestamp(ts, 0)
        .map(|dt| dt.with_timezone(&Local).format("%H:%M:%S").to_string())
        .unwrap_or_else(|| "--:--:--".to_string())
}

/// 渲染自定义底部状态栏（舒适 30px / 紧凑 26px）。
#[allow(clippy::too_many_arguments)]
pub fn render_statusbar(
    lcu: &LcuStatus,
    server: &ServerStatus,
    admin_verified: bool,
    sync: &SyncStatus,
    palette: Palette,
    density: DensityMetrics,
    on_sync_self: impl Fn(&mut Window, &mut App) + 'static,
    on_refresh_roster: impl Fn(&mut Window, &mut App) + 'static,
) -> impl IntoElement {
    let lcu_dot = if lcu.connected {
        palette.green
    } else {
        palette.text_muted
    };
    let lcu_text = if let Some(s) = &lcu.summoner {
        format!("LCU: {} · {}", lcu.phase_label(), s.full_name())
    } else {
        format!("LCU: {}", lcu.phase_label())
    };

    let server_dot = if server.connected {
        palette.green
    } else {
        palette.red
    };
    let server_text = if server.connected {
        format!("服务端在线 {}", server.version.as_deref().unwrap_or(""))
    } else {
        "服务端离线".to_string()
    };

    let sync_text = if sync.running {
        if sync.total > 0 {
            format!("正在同步 {} ({}/{})", sync.label, sync.done, sync.total)
        } else {
            format!("正在同步 {}...", sync.label)
        }
    } else if let Some(err) = &sync.last_error {
        format!("同步提示: {}", err)
    } else if let Some(summary) = &sync.last_summary {
        summary.clone()
    } else if let Some(ts) = sync.last_sync_at {
        format!("最近同步 {}", format_clock(ts))
    } else {
        "就绪".to_string()
    };

    let sync_color = if sync.running {
        palette.accent
    } else if sync.last_error.is_some() {
        palette.amber
    } else {
        palette.text_secondary
    };

    let role_badge = if admin_verified {
        Some(("Admin", palette.amber_soft, palette.amber))
    } else if server.connected && server.role.is_some() {
        Some(("Member", palette.accent_soft, palette.accent))
    } else {
        None
    };

    let fs = (density.fs_xs - 0.5).max(10.5);

    StatusBar::new()
        .h(px(density.statusbar_h))
        .px_3()
        .bg(palette.bg_chrome)
        .border_t_1()
        .border_color(palette.border)
        .text_size(px(fs))
        .left(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(6.0)).h(px(6.0)).rounded(px(3.0)).bg(lcu_dot))
                .child(div().text_color(palette.text_secondary).child(lcu_text)),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_color(sync_color)
                .when(sync.running, |el| {
                    el.child(Icon::new(IconName::LoaderCircle).text_color(palette.accent))
                })
                .child(sync_text),
        )
        .right(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().w(px(6.0)).h(px(6.0)).rounded(px(3.0)).bg(server_dot))
                .child(div().text_color(palette.text_secondary).child(server_text))
                .when_some(role_badge, |el, (label, role_bg, role_fg)| {
                    el.child(
                        div()
                            .px(px(6.0))
                            .py(px(1.0))
                            .rounded(px(4.0))
                            .bg(role_bg)
                            .text_size(px((fs - 0.5).max(10.0)))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(role_fg)
                            .child(label),
                    )
                })
                .child(div().w(px(1.0)).h(px(12.0)).bg(palette.border))
                .child(
                    div()
                        .id("sb-sync-self")
                        .px(px(6.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .gap_1()
                        .cursor_pointer()
                        .text_color(palette.text_secondary)
                        .hover(|s| s.bg(palette.bg_hover).text_color(palette.text_primary))
                        .on_click(move |_, window, cx| on_sync_self(window, cx))
                        .child(Icon::new(IconName::RotateCw).text_color(palette.accent))
                        .child("同步"),
                )
                .child(
                    div()
                        .id("sb-refresh-roster")
                        .px(px(6.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .flex()
                        .items_center()
                        .gap_1()
                        .cursor_pointer()
                        .text_color(palette.text_secondary)
                        .hover(|s| s.bg(palette.bg_hover).text_color(palette.text_primary))
                        .on_click(move |_, window, cx| on_refresh_roster(window, cx))
                        .child(Icon::new(IconName::RefreshCw).text_color(palette.text_secondary))
                        .child("刷新"),
                ),
        )
}
