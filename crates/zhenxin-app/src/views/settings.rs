//! 设置视图：服务端连接与鉴权测试、外观/同步/托盘偏好、缓存管理与关于信息。

use crate::config::{asset_cache_dir, config_file_path, AppConfig};
use crate::state::ServerStatus;
use crate::theme::Palette;
use crate::ui::badge_pill;
use crate::views::{action_btn, card, section_title, ActionCb, BoolCb};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::Side;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{div, px, App, Div, Entity, ParentElement as _, Styled as _, Window};

/// 设置视图输入控件。
pub struct SettingsInputs<'a> {
    pub server_url: &'a Entity<InputState>,
    pub api_token: &'a Entity<InputState>,
    pub uploader_name: &'a Entity<InputState>,
}

/// 设置视图回调。
pub struct SettingsCallbacks {
    pub on_save_and_test: ActionCb,
    pub on_test_only: ActionCb,
    pub on_toggle_theme: ActionCb,
    pub on_toggle_auto_sync: BoolCb,
    pub on_toggle_min_to_tray: BoolCb,
    pub on_refresh_cache_stats: ActionCb,
    pub on_clear_cache: ActionCb,
}

/// 渲染设置页面。
#[allow(clippy::too_many_arguments)]
pub fn render_settings_view(
    cfg: &AppConfig,
    server: &ServerStatus,
    cache_bytes: u64,
    cache_files: usize,
    notice: Option<&str>,
    inputs: SettingsInputs<'_>,
    palette: Palette,
    cb: SettingsCallbacks,
) -> Div {
    let on_save = cb.on_save_and_test.clone();
    let on_test = cb.on_test_only.clone();
    let on_theme = cb.on_toggle_theme.clone();
    let on_auto = cb.on_toggle_auto_sync.clone();
    let on_tray = cb.on_toggle_min_to_tray.clone();
    let on_refresh_c = cb.on_refresh_cache_stats.clone();
    let on_clear_c = cb.on_clear_cache.clone();

    let status_badge = if server.connected {
        badge_pill(
            format!(
                "在线 · {} · {}",
                server.role_label(),
                server.version.as_deref().unwrap_or("未知版本")
            ),
            palette.green_soft,
            palette.green,
        )
    } else {
        badge_pill("未连接", palette.red_soft, palette.red)
    };

    let conn_card = card(palette)
        .flex()
        .flex_col()
        .gap_3()
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(section_title("服务端连接", palette))
                .child(status_badge),
        )
        .child(form_row(
            "服务端地址",
            inputs.server_url,
            "例如 http://127.0.0.1:8787",
            palette,
        ))
        .child(form_row(
            "访问令牌 (Token)",
            inputs.api_token,
            "填入 MEMBER_TOKEN 或 ADMIN_TOKEN",
            palette,
        ))
        .child(form_row(
            "上传者备注（可选）",
            inputs.uploader_name,
            "留空则自动使用当前召唤师名",
            palette,
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .pt_1()
                .child(action_btn(
                    "set-save-test",
                    "保存并测试连接",
                    palette.accent,
                    palette.accent_fg,
                    palette.accent_hover,
                    palette.accent,
                    move |w, cx| on_save(w, cx),
                ))
                .child(action_btn(
                    "set-test-only",
                    "仅测试连接",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    move |w, cx| on_test(w, cx),
                )),
        )
        .when_some(server.error.as_deref(), |el, err| {
            el.child(
                div()
                    .text_size(px(11.5))
                    .text_color(palette.red)
                    .child(format!("连接错误: {err}")),
            )
        })
        .when_some(notice, |el, msg| {
            el.child(
                div()
                    .text_size(px(11.5))
                    .text_color(palette.green)
                    .child(msg.to_string()),
            )
        });

    let pref_card = card(palette)
        .flex()
        .flex_col()
        .gap_3()
        .child(section_title("外观与行为", palette))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(palette.text_primary)
                                .child("深色哑光电竞主题"),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(palette.text_muted)
                                .child("关闭后切换为浅色清爽模式"),
                        ),
                )
                .child(
                    Switch::new("set-theme-switch")
                        .checked(cfg.theme.is_dark())
                        .label_side(Side::Left)
                        .label(if cfg.theme.is_dark() {
                            "深色"
                        } else {
                            "浅色"
                        })
                        .on_change(move |_, w, cx| on_theme(w, cx)),
                ),
        )
        .child(div().h(px(1.0)).bg(palette.border))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(palette.text_primary)
                                .child("自动增量同步对局"),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(palette.text_muted)
                                .child("连接客户端、切号与对局结束时自动去重上传"),
                        ),
                )
                .child(
                    Switch::new("set-auto-sync-switch")
                        .checked(cfg.auto_sync)
                        .label_side(Side::Left)
                        .label(if cfg.auto_sync { "开启" } else { "关闭" })
                        .on_change(move |checked, w, cx| on_toggle_value(checked, &on_auto, w, cx)),
                ),
        )
        .child(div().h(px(1.0)).bg(palette.border))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(palette.text_primary)
                                .child("关闭窗口最小化到系统托盘"),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(palette.text_muted)
                                .child("关闭后点击标题栏关闭按钮直接退出应用"),
                        ),
                )
                .child(
                    Switch::new("set-min-tray-switch")
                        .checked(cfg.minimize_to_tray)
                        .label_side(Side::Left)
                        .label(if cfg.minimize_to_tray {
                            "开启"
                        } else {
                            "关闭"
                        })
                        .on_change(move |checked, w, cx| on_toggle_value(checked, &on_tray, w, cx)),
                ),
        );

    let cache_card = card(palette)
        .flex()
        .flex_col()
        .gap_3()
        .child(section_title("图标与离线缓存", palette))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(palette.text_primary)
                                .child(format!(
                                    "已缓存 {cache_files} 个 PNG 图标（{:.2} MB）",
                                    cache_bytes as f64 / (1024.0 * 1024.0)
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(palette.text_muted)
                                .child(format!("缓存路径: {}", asset_cache_dir().display())),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(action_btn(
                            "set-refresh-cache",
                            "刷新统计",
                            palette.bg_elevated,
                            palette.text_secondary,
                            palette.bg_hover,
                            palette.border,
                            move |w, cx| on_refresh_c(w, cx),
                        ))
                        .child(action_btn(
                            "set-clear-cache",
                            "清理缓存",
                            palette.red_soft,
                            palette.red,
                            palette.bg_hover,
                            palette.red,
                            move |w, cx| on_clear_c(w, cx),
                        )),
                ),
        )
        .child(
            div()
                .text_size(px(11.0))
                .text_color(palette.text_muted)
                .child(format!("配置文件: {}", config_file_path().display())),
        );

    let about_card = card(palette)
        .flex()
        .flex_col()
        .gap_2()
        .child(section_title("关于 ZhenxinHex", palette))
        .child(
            div()
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .child(format!("版本: v{} · 架构: 纯 Rust + GPUI（无 WebView2）", env!("CARGO_PKG_VERSION"))),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child("算法模型: OpenSkill (Plackett-Luce) + 5 项表现微调（KDA/参团/伤害/承伤/治疗，默认 0.15）"),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child("图标加载: 混合 LCU 优先 + Data Dragon 兜底 + 本地磁盘缓存"),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child("基于开源项目 wnzzer/rank-analysis 精简重构，MIT 协议。"),
        );

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap_4()
        .child(conn_card)
        .child(pref_card)
        .child(cache_card)
        .child(about_card)
}

fn form_row(
    label: &'static str,
    input: &Entity<InputState>,
    _placeholder: &'static str,
    palette: Palette,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .w(px(140.0))
                .flex_shrink_0()
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .max_w(px(440.0))
                .child(Input::new(input).h(px(28.0))),
        )
}

fn on_toggle_value(checked: &bool, cb: &BoolCb, window: &mut Window, cx: &mut App) {
    cb(*checked, window, cx);
}
