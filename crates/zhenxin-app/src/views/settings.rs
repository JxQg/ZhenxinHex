//! 设置视图：服务端连接与鉴权测试、外观与展示（深浅底色、6 组按钮主题色、舒适/紧凑密度）、
//! 同步/托盘偏好、缓存管理与关于信息。

use crate::config::{
    asset_cache_dir, config_file_path, AccentPreset, AppConfig, ThemePreference, UiDensity,
};
use crate::state::{AdminAuthStatus, ServerStatus};
use crate::theme::{AccentTokens, DensityMetrics, Palette};
use crate::ui::badge_pill_sized;
use crate::views::{action_btn, card, section_title, ActionCb, BoolCb};
use gpui::component::input::{Input, InputState};
use gpui::component::switch::Switch;
use gpui::component::Side;
use gpui::prelude::FluentBuilder as _;
use gpui::{
    div, px, App, Div, Entity, FontWeight, InteractiveElement as _, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, Window,
};
use std::rc::Rc;

pub type ThemeCb = Rc<dyn Fn(ThemePreference, &mut Window, &mut App)>;
pub type AccentCb = Rc<dyn Fn(AccentPreset, &mut Window, &mut App)>;
pub type DensityCb = Rc<dyn Fn(UiDensity, &mut Window, &mut App)>;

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
    pub on_select_theme: ThemeCb,
    pub on_select_accent: AccentCb,
    pub on_select_density: DensityCb,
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
    is_dark: bool,
    server: &ServerStatus,
    admin_auth: &AdminAuthStatus,
    cache_bytes: u64,
    cache_files: usize,
    notice: Option<&str>,
    inputs: SettingsInputs<'_>,
    palette: Palette,
    density: DensityMetrics,
    cb: SettingsCallbacks,
) -> Div {
    let on_save = cb.on_save_and_test.clone();
    let on_test = cb.on_test_only.clone();
    let on_verify_admin = cb.on_verify_admin.clone();
    let on_auto = cb.on_toggle_auto_sync.clone();
    let on_auto_enroll = cb.on_toggle_auto_enroll.clone();
    let on_tray = cb.on_toggle_min_to_tray.clone();
    let on_refresh_c = cb.on_refresh_cache_stats.clone();
    let on_clear_c = cb.on_clear_cache.clone();
    let badge_fs = (density.fs_xs - 0.5).max(10.0);

    let status_badge = if server.connected {
        badge_pill_sized(
            format!(
                "在线 · {} · {}",
                server.role_label(),
                server.version.as_deref().unwrap_or("未知版本")
            ),
            palette.green_soft,
            palette.green,
            badge_fs,
        )
    } else {
        badge_pill_sized("未连接", palette.red_soft, palette.red, badge_fs)
    };

    let admin_badge = if admin_auth.checking {
        badge_pill_sized(
            "管理密钥校验中...",
            palette.amber_soft,
            palette.amber,
            badge_fs,
        )
    } else if admin_auth.verified {
        badge_pill_sized(
            "已校验 · 管理模块已启用",
            palette.green_soft,
            palette.green,
            badge_fs,
        )
    } else if admin_auth.configured {
        badge_pill_sized("校验失败", palette.red_soft, palette.red, badge_fs)
    } else {
        badge_pill_sized("未启用", palette.bg_elevated, palette.text_muted, badge_fs)
    };

    let conn_card = card(palette, density)
        .flex()
        .flex_col()
        .gap(px(density.gap))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(section_title("服务端连接", palette, density))
                .child(status_badge),
        )
        .child(form_row(
            "服务端地址",
            inputs.server_url,
            "例如 http://127.0.0.1:8787",
            palette,
            density,
        ))
        .child(form_row(
            "成员访问令牌 (Token)",
            inputs.api_token,
            "填入 MEMBER_TOKEN 或通用访问令牌",
            palette,
            density,
        ))
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .flex_wrap()
                .child(
                    div()
                        .w(px(156.0))
                        .flex_shrink_0()
                        .text_size(px(density.fs_sm))
                        .text_color(palette.text_secondary)
                        .child("管理员服务器密钥（可选）"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(220.0))
                        .max_w(px(440.0))
                        .child(Input::new(inputs.admin_token).h(px(density.input_h))),
                )
                .child(admin_badge),
        )
        .child(form_row(
            "上传者备注（可选）",
            inputs.uploader_name,
            "留空则自动使用当前召唤师名",
            palette,
            density,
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
                    density,
                    move |w, cx| on_save(w, cx),
                ))
                .child(action_btn(
                    "set-test-only",
                    "仅校验连接",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    density,
                    move |w, cx| on_test(w, cx),
                ))
                .child(action_btn(
                    "set-verify-admin",
                    "校验管理密钥",
                    palette.bg_elevated,
                    palette.text_secondary,
                    palette.bg_hover,
                    palette.border,
                    density,
                    move |w, cx| on_verify_admin(w, cx),
                )),
        )
        .when_some(admin_auth.error.as_deref(), |el, err| {
            el.child(
                div()
                    .text_size(px(density.fs_xs))
                    .text_color(palette.red)
                    .child(format!("管理密钥校验失败: {err}")),
            )
        })
        .when_some(server.error.as_deref(), |el, err| {
            el.child(
                div()
                    .text_size(px(density.fs_xs))
                    .text_color(palette.red)
                    .child(format!("连接错误: {err}")),
            )
        })
        .when_some(notice, |el, msg| {
            el.child(
                div()
                    .text_size(px(density.fs_xs))
                    .text_color(palette.green)
                    .child(msg.to_string()),
            )
        });

    // 按钮与交互主题色预设选择器（深浅底色保持不变）
    let accent_picker = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .flex_wrap()
        .children(
            AccentPreset::ALL
                .into_iter()
                .enumerate()
                .map(|(i, preset)| {
                    let active = cfg.accent == preset;
                    let swatch = AccentTokens::resolve(preset, is_dark).accent;
                    let on_pick = cb.on_select_accent.clone();
                    div()
                        .id(("set-accent", i))
                        .px(px(10.0))
                        .py(px(if density.is_compact { 5.0 } else { 7.0 }))
                        .rounded(px(density.radius))
                        .border_1()
                        .border_color(if active {
                            palette.accent
                        } else {
                            palette.border
                        })
                        .bg(if active {
                            palette.accent_soft
                        } else {
                            palette.bg_elevated
                        })
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(7.0))
                        .hover(|s| s.bg(palette.bg_hover))
                        .on_click(move |_, w, cx| on_pick(preset, w, cx))
                        .child(
                            div()
                                .w(px(14.0))
                                .h(px(14.0))
                                .rounded(px(7.0))
                                .bg(swatch)
                                .border_1()
                                .border_color(palette.border_strong),
                        )
                        .child(
                            div()
                                .text_size(px(density.fs_xs))
                                .font_weight(if active {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(if active {
                                    palette.accent
                                } else {
                                    palette.text_primary
                                })
                                .child(preset.label()),
                        )
                }),
        );

    // 舒适 / 紧凑展示密度切换
    let density_picker = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .flex_wrap()
        .children(
            [
                (
                    UiDensity::Comfortable,
                    format!("{}（默认）", UiDensity::Comfortable.label()),
                    "14px 基础字号 · 宽松间距",
                ),
                (
                    UiDensity::Compact,
                    UiDensity::Compact.label().to_string(),
                    "12.5px 高密度字号 · 紧凑排版",
                ),
            ]
            .into_iter()
            .enumerate()
            .map(|(i, (mode, title, desc))| {
                let active = cfg.density == mode;
                let on_pick = cb.on_select_density.clone();
                div()
                    .id(("set-density", i))
                    .px(px(12.0))
                    .py(px(if density.is_compact { 6.0 } else { 8.0 }))
                    .rounded(px(density.radius))
                    .border_1()
                    .border_color(if active {
                        palette.accent
                    } else {
                        palette.border
                    })
                    .bg(if active {
                        palette.accent_soft
                    } else {
                        palette.bg_elevated
                    })
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .hover(|s| s.bg(palette.bg_hover))
                    .on_click(move |_, w, cx| on_pick(mode, w, cx))
                    .child(
                        div()
                            .text_size(px(density.fs_sm))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if active {
                                palette.accent
                            } else {
                                palette.text_primary
                            })
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(px((density.fs_xs - 0.5).max(10.0)))
                            .text_color(palette.text_muted)
                            .child(desc),
                    )
            }),
        );

    // 跟随系统 / 浅色 / 深色三段外观模式切换
    let theme_picker = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .flex_wrap()
        .children(
            ThemePreference::ALL
                .into_iter()
                .enumerate()
                .map(|(i, mode)| {
                    let active = cfg.theme == mode;
                    let on_pick = cb.on_select_theme.clone();
                    let desc = match mode {
                        ThemePreference::System => {
                            if is_dark {
                                "当前系统：深色"
                            } else {
                                "当前系统：浅色"
                            }
                        }
                        ThemePreference::Light => "明亮低疲劳纸白表面",
                        ThemePreference::Dark => "深邃护眼夜间表面",
                    };
                    div()
                        .id(("set-theme", i))
                        .px(px(12.0))
                        .py(px(if density.is_compact { 6.0 } else { 8.0 }))
                        .rounded(px(density.radius))
                        .border_1()
                        .border_color(if active {
                            palette.accent
                        } else {
                            palette.border
                        })
                        .bg(if active {
                            palette.accent_soft
                        } else {
                            palette.bg_elevated
                        })
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .hover(|s| s.bg(palette.bg_hover))
                        .on_click(move |_, w, cx| on_pick(mode, w, cx))
                        .child(
                            div()
                                .text_size(px(density.fs_sm))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(if active {
                                    palette.accent
                                } else {
                                    palette.text_primary
                                })
                                .child(mode.label()),
                        )
                        .child(
                            div()
                                .text_size(px((density.fs_xs - 0.5).max(10.0)))
                                .text_color(palette.text_muted)
                                .child(desc),
                        )
                }),
        );

    let appearance_card = card(palette, density)
        .flex()
        .flex_col()
        .gap(px(density.gap))
        .child(section_title("外观与展示", palette, density))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(density.gap_sm))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(density.fs_base))
                                .text_color(palette.text_primary)
                                .child("外观模式"),
                        )
                        .child(
                            div()
                                .text_size(px(density.fs_xs))
                                .text_color(palette.text_muted)
                                .child(
                                    "支持跟随 Windows 系统深浅设置自动切换，或手动固定为浅色 / 深色",
                                ),
                        ),
                )
                .child(theme_picker),
        )
        .child(div().h(px(1.0)).bg(palette.border))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(density.gap_sm))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(density.fs_base))
                                .text_color(palette.text_primary)
                                .child("按钮与强调主题色"),
                        )
                        .child(
                            div()
                                .text_size(px(density.fs_xs))
                                .text_color(palette.text_muted)
                                .child("仅调整主按钮、选中高亮与导航指示条，不改变当前深浅底色"),
                        ),
                )
                .child(accent_picker),
        )
        .child(div().h(px(1.0)).bg(palette.border))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(density.gap_sm))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(density.fs_base))
                                .text_color(palette.text_primary)
                                .child("界面展示密度"),
                        )
                        .child(
                            div()
                                .text_size(px(density.fs_xs))
                                .text_color(palette.text_muted)
                                .child(
                                    "全局切换字体大小、卡片内边距与列表行高，即时生效并自动保存",
                                ),
                        ),
                )
                .child(density_picker),
        );

    let behavior_card = card(palette, density)
        .flex()
        .flex_col()
        .gap(px(density.gap))
        .child(section_title("同步与托盘行为", palette, density))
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
                                .text_size(px(density.fs_base))
                                .text_color(palette.text_primary)
                                .child("自动增量同步对局"),
                        )
                        .child(
                            div()
                                .text_size(px(density.fs_xs))
                                .text_color(palette.text_muted)
                                .child("连接客户端、切号与对局结束时自动去重上传"),
                        ),
                )
                .child(
                    Switch::new("set-auto-sync-switch")
                        .checked(cfg.auto_sync)
                        .label_side(Side::Left)
                        .label(if cfg.auto_sync { "开启" } else { "关闭" })
                        .on_click(move |checked, w, cx| on_toggle_value(checked, &on_auto, w, cx)),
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
                                .text_size(px(density.fs_base))
                                .text_color(palette.text_primary)
                                .child("连接客户端时自动加入名单"),
                        )
                        .child(
                            div()
                                .text_size(px(density.fs_xs))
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
                        .on_click(move |checked, w, cx| {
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
                                .text_size(px(density.fs_base))
                                .text_color(palette.text_primary)
                                .child("关闭窗口最小化到系统托盘"),
                        )
                        .child(
                            div()
                                .text_size(px(density.fs_xs))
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
                        .on_click(move |checked, w, cx| on_toggle_value(checked, &on_tray, w, cx)),
                ),
        );

    let cache_card = card(palette, density)
        .flex()
        .flex_col()
        .gap(px(density.gap))
        .child(section_title("图标与离线缓存", palette, density))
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
                                .text_size(px(density.fs_base))
                                .text_color(palette.text_primary)
                                .child(format!(
                                    "已缓存 {cache_files} 个 PNG 图标（{:.2} MB）",
                                    cache_bytes as f64 / (1024.0 * 1024.0)
                                )),
                        )
                        .child(
                            div()
                                .text_size(px(density.fs_xs))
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
                            density,
                            move |w, cx| on_refresh_c(w, cx),
                        ))
                        .child(action_btn(
                            "set-clear-cache",
                            "清理缓存",
                            palette.red_soft,
                            palette.red,
                            palette.bg_hover,
                            palette.red,
                            density,
                            move |w, cx| on_clear_c(w, cx),
                        )),
                ),
        )
        .child(
            div()
                .text_size(px(density.fs_xs))
                .text_color(palette.text_muted)
                .child(format!("配置文件: {}", config_file_path().display())),
        );

    let about_card = card(palette, density)
        .flex()
        .flex_col()
        .gap(px(density.gap_sm))
        .child(section_title("关于 ZhenxinHex", palette, density))
        .child(
            div()
                .text_size(px(density.fs_sm))
                .text_color(palette.text_secondary)
                .child(format!("版本: v{}", env!("CARGO_PKG_VERSION"))),
        )
        .child(
            div()
                .text_size(px(density.fs_xs))
                .text_color(palette.text_muted)
                .child("评分模型: OpenSkill (Plackett-Luce) + 5 项队内表现微调"),
        )
        .child(
            div()
                .text_size(px(density.fs_xs))
                .text_color(palette.text_muted)
                .child("定级规则: 满 10 场有效内战计入正式排行榜"),
        )
        .child(
            div()
                .text_size(px(density.fs_xs))
                .text_color(palette.text_muted)
                .child("开源协议: MIT License"),
        );

    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(density.gap))
        .child(conn_card)
        .child(appearance_card)
        .child(behavior_card)
        .child(cache_card)
        .child(about_card)
}

fn form_row(
    label: &'static str,
    input: &Entity<InputState>,
    _placeholder: &'static str,
    palette: Palette,
    density: DensityMetrics,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .w(px(156.0))
                .flex_shrink_0()
                .text_size(px(density.fs_sm))
                .text_color(palette.text_secondary)
                .child(label),
        )
        .child(
            div()
                .flex_1()
                .max_w(px(440.0))
                .child(Input::new(input).h(px(density.input_h))),
        )
}

fn on_toggle_value(checked: &bool, cb: &BoolCb, window: &mut Window, cx: &mut App) {
    cb(*checked, window, cx);
}
