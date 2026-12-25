//! 设置视图：服务端连接与鉴权测试、外观/同步/托盘偏好、缓存管理与关于信息。

use crate::config::{asset_cache_dir, config_file_path, AppConfig};
use crate::state::{AdminAuthStatus, ServerStatus};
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
    pub admin_token: &'a Entity<InputState>,
    pub uploader_name: &'a Entity<InputState>,
}

/// 设置视图回调。
pub struct SettingsCallbacks {
    pub on_save_and_test: ActionCb,
    pub on_test_only: ActionCb,
    pub on_verify_admin: ActionCb,
    pub on_toggle_theme: ActionCb,
    pub on_toggle_auto_sync: BoolCb,
    pub on_toggle_auto_enroll: BoolCb,
    pub on_toggle_min_to_tray: BoolCb,
    pub on_refresh_cache_stats: ActionCb,
    pub on_clear_cache: ActionCb,
}

/// 渲染设置页面。
#[allow(clippy::too_many_arguments)]
pub fn render_settings_view(
    cfg: &AppConfig,
    server: &ServerStatus,
    admin_auth: &AdminAuthStatus,
    cache_bytes: u64,
    cache_files: usize,
    notice: Option<&str>,
    inputs: SettingsInputs<'_>,
    palette: Palette,
    cb: SettingsCallbacks,
) -> Div {
    let on_save = cb.on_save_and_test.clone();
    let on_test = cb.on_test_only.clone();
    let on_verify_admin = cb.on_verify_admin.clone();
    let on_theme = cb.on_toggle_theme.clone();
    let on_auto = cb.on_toggle_auto_sync.clone();
    let on_auto_enroll = cb.on_toggle_auto_enroll.clone();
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

    let admin_badge = if admin_auth.checking {
        badge_pill("管理密钥校验中...", palette.amber_soft, palette.amber)
    } else if admin_auth.verified {
        badge_pill("已校验 · 管理模块已启用", palette.green_soft, palette.green)
    } else if admin_auth.configured {
        badge_pill("校验失败", palette.red_soft, palette.red)
    } else {
        badge_pill("未启用", palette.bg_elevated, palette.text_muted)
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
            "成员访问令牌 (Token)",
            inputs.api_token,
            "填入 MEMBER_TOKEN 或通用访问令牌",
            palette,
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .flex_wrap()
                .child(
                    div()
                        .w(px(140.0))
                        .flex_shrink_0()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .child("管理员服务器密钥（可选）"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(220.0))
                        .max_w(px(440.0))
                        .child(Input::new(inputs.admin_token).h(px(28.0))),
                )
                .child(admin_badge),
        )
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
                .flex_wrap()
                .child(action_btn(
                    "set-save-test",
                    "保存并校验",
                    palette.accent,
                    palette.accent_fg,
                    palette.accent_hover,
                    palette.accent,
                    move |w, cx| on_save(w, cx),
                ))
                .child(action_btn(
                    "set-test-only",
                    "仅校验连接",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    move |w, cx| on_test(w, cx),
                ))
                .child(action_btn(
                    "set-verify-admin",
                    "校验管理密钥",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    move |w, cx| on_verify_admin(w, cx),
                )),
        )
        .when_some(admin_auth.error.as_deref(), |el, err| {
            el.child(
                div()
                    .text_size(px(11.5))
                    .text_color(palette.red)
                    .child(format!("管理密钥校验失败: {err}")),
            )
        })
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
                                .child("深色外观"),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(palette.text_muted)
                                .child("关闭后切换为浅色外观"),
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
                                .child("连接客户端时自动加入名单"),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(palette.text_muted)
                                .child("检测到当前账号不在名单中时自动录入"),
                        ),
                )
                .child(
                    Switch::new("set-auto-enroll-switch")
                        .checked(cfg.auto_enroll_self)
                        .label_side(Side::Left)
                        .label(if cfg.auto_enroll_self {
                            "开启"
                        } else {
                            "关闭"
                        })
                        .on_change(move |checked, w, cx| {
                            on_toggle_value(checked, &on_auto_enroll, w, cx)
                        }),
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
                                .child("开启后关闭窗口会隐藏并移除任务栏图标，仅保留系统托盘图标；关闭则直接退出"),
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
                .child(format!("版本: v{}", env!("CARGO_PKG_VERSION"))),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child("评分模型: OpenSkill (Plackett-Luce) + 5 项队内表现微调"),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child("定级规则: 满 10 场有效内战计入正式排行榜"),
        )
        .child(
            div()
                .text_size(px(11.5))
                .text_color(palette.text_muted)
                .child("开源协议: MIT License"),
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
