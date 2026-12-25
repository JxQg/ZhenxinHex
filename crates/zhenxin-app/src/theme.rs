//! ZhenxinHex 视觉主题与色彩令牌（海克斯鎏金战术台深/浅双主题）。
//!
//! 提供统一的 `Palette` 结构体供自绘组件（侧栏、状态栏、趋势图、对局行等）使用，
//! 并同步更新 `gpui_kit::component::Theme` 的 `colors` 与 `tokens`，保证内置组件观感一致。

use crate::config::ThemePreference;
use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{px, App, Hsla, Rgba};

/// 将 `0xRRGGBB` 转换为不透明 `Hsla`。
#[inline]
pub fn hex(rgb: u32) -> Hsla {
    hexa(rgb, 1.0)
}

/// 将 `0xRRGGBB` 与透明度 `[0.0, 1.0]` 转换为 `Hsla`。
#[inline]
pub fn hexa(rgb: u32, a: f32) -> Hsla {
    let r = ((rgb >> 16) & 0xFF) as f32 / 255.0;
    let g = ((rgb >> 8) & 0xFF) as f32 / 255.0;
    let b = (rgb & 0xFF) as f32 / 255.0;
    Hsla::from(Rgba { r, g, b, a })
}

/// ZhenxinHex 应用级色彩语义令牌。
#[derive(Clone, Copy, Debug)]
pub struct Palette {
    #[allow(dead_code)]
    pub is_dark: bool,
    /// 应用底层画布背景。
    pub bg_canvas: Hsla,
    /// 标题栏、侧栏、状态栏等框架背景。
    pub bg_chrome: Hsla,
    /// 主卡片表面。
    pub bg_card: Hsla,
    /// 浮层、输入框、次级容器背景。
    pub bg_elevated: Hsla,
    /// 悬停背景。
    pub bg_hover: Hsla,
    /// 默认描边。
    pub border: Hsla,
    /// 强化描边 / 分隔线。
    pub border_strong: Hsla,
    /// 主文本。
    pub text_primary: Hsla,
    /// 次要文本。
    pub text_secondary: Hsla,
    /// 弱化提示文本。
    pub text_muted: Hsla,
    /// 品牌主强调色（海克斯鎏金）。
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub accent_hover: Hsla,
    pub accent_fg: Hsla,
    /// 蓝方阵营强调色。
    pub blue: Hsla,
    pub blue_soft: Hsla,
    /// 红方 / 负向 / 危险色。
    pub red: Hsla,
    pub red_soft: Hsla,
    /// 胜利 / 在线 / 加分色。
    pub green: Hsla,
    pub green_soft: Hsla,
    /// 警告 / 暂定置信度 / 琥珀金。
    pub amber: Hsla,
    pub amber_soft: Hsla,
    /// 蓝色胜方底色。
    pub blue_team_bg: Hsla,
    /// 红色败方/红方底色。
    pub red_team_bg: Hsla,
}

impl Palette {
    /// 根据用户偏好获取调色板。
    pub fn for_pref(pref: ThemePreference) -> Self {
        if pref.is_dark() {
            Self::dark()
        } else {
            Self::light()
        }
    }

    /// 深色海克斯鎏金战术台（默认）。
    pub fn dark() -> Self {
        Self {
            is_dark: true,
            bg_canvas: hex(0x0A0F18),
            bg_chrome: hex(0x0D131F),
            bg_card: hex(0x111824),
            bg_elevated: hex(0x172030),
            bg_hover: hex(0x1E2A3D),
            border: hex(0x223047),
            border_strong: hex(0x334563),
            text_primary: hex(0xE8EEF6),
            text_secondary: hex(0x9EB0C7),
            text_muted: hex(0x7386A0),
            accent: hex(0xC8AA6E),
            accent_soft: hexa(0xC8AA6E, 0.14),
            accent_hover: hex(0xDCC28A),
            accent_fg: hex(0x0B0F17),
            blue: hex(0x3B82F6),
            blue_soft: hexa(0x3B82F6, 0.14),
            red: hex(0xE11D48),
            red_soft: hexa(0xE11D48, 0.14),
            green: hex(0x10B981),
            green_soft: hexa(0x10B981, 0.14),
            amber: hex(0xF59E0B),
            amber_soft: hexa(0xF59E0B, 0.16),
            blue_team_bg: hexa(0x3B82F6, 0.08),
            red_team_bg: hexa(0xE11D48, 0.08),
        }
    }

    /// 浅色哑光金模式。
    pub fn light() -> Self {
        Self {
            is_dark: false,
            bg_canvas: hex(0xF4F6F9),
            bg_chrome: hex(0xE9EEF5),
            bg_card: hex(0xFFFFFF),
            bg_elevated: hex(0xF7F9FC),
            bg_hover: hex(0xE6ECF4),
            border: hex(0xD2DCE8),
            border_strong: hex(0xB4C2D4),
            text_primary: hex(0x111B2B),
            text_secondary: hex(0x3B4D66),
            text_muted: hex(0x62748E),
            accent: hex(0x9A7B3E),
            accent_soft: hexa(0x9A7B3E, 0.13),
            accent_hover: hex(0x84672F),
            accent_fg: hex(0xFFFFFF),
            blue: hex(0x2563EB),
            blue_soft: hexa(0x2563EB, 0.11),
            red: hex(0xE11D48),
            red_soft: hexa(0xE11D48, 0.10),
            green: hex(0x059669),
            green_soft: hexa(0x059669, 0.11),
            amber: hex(0xB45309),
            amber_soft: hexa(0xB45309, 0.11),
            blue_team_bg: hexa(0x2563EB, 0.08),
            red_team_bg: hexa(0xE11D48, 0.08),
        }
    }
}

/// 将 ZhenxinHex 配色与基础排版参数应用到 `gpui-kit` 全局主题。
pub fn apply_theme(pref: ThemePreference, cx: &mut App) {
    let mode = if pref.is_dark() {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    Theme::change(mode, None, cx);
    let p = Palette::for_pref(pref);
    let theme = Theme::global_mut(cx);

    theme.radius = px(4.0);
    theme.radius_lg = px(4.0);
    theme.font_size = px(13.0);
    theme.mono_font_size = px(12.0);
    theme.shadow = false;
    #[cfg(windows)]
    {
        theme.font_family = "Microsoft YaHei UI".into();
    }

    let c = &mut theme.colors;
    c.background = p.bg_canvas;
    c.foreground = p.text_primary;
    c.border = p.border;
    c.input = p.border_strong;
    c.ring = p.accent;
    c.primary = p.accent;
    c.primary_foreground = p.accent_fg;
    c.primary_hover = p.accent_hover;
    c.primary_active = p.accent;
    c.secondary = p.bg_elevated;
    c.secondary_foreground = p.text_primary;
    c.secondary_hover = p.bg_hover;
    c.secondary_active = p.border;
    c.muted = p.bg_elevated;
    c.muted_foreground = p.text_muted;
    c.accent = p.bg_hover;
    c.accent_foreground = p.text_primary;
    c.popover = p.bg_card;
    c.popover_foreground = p.text_primary;
    c.danger = p.red;
    c.danger_foreground = hex(0xFFFFFF);
    c.success = p.green;
    c.success_foreground = hex(0xFFFFFF);
    c.warning = p.amber;
    c.warning_foreground = hex(0x0F172A);
    c.info = p.accent;
    c.info_foreground = p.accent_fg;
    c.title_bar = p.bg_chrome;
    c.title_bar_border = p.border;
    c.status_bar = p.bg_chrome;
    c.status_bar_border = p.border;
    c.sidebar = p.bg_chrome;
    c.sidebar_border = p.border;
    c.sidebar_foreground = p.text_secondary;
    c.sidebar_accent = p.accent_soft;
    c.sidebar_accent_foreground = p.accent;
    c.table = p.bg_card;
    c.table_head = p.bg_elevated;
    c.table_hover = p.bg_hover;
    c.table_row_border = p.border;
    c.progress_bar = p.accent;
    c.switch = p.border_strong;
    c.switch_thumb = hex(0xFFFFFF);
    c.button_primary = p.accent;
    c.button_primary_foreground = p.accent_fg;
    c.button_primary_hover = p.accent_hover;
    c.button_primary_active = p.accent;

    let t = &mut theme.tokens;
    t.background = p.bg_canvas.into();
    t.foreground = p.text_primary.into();
    t.border = p.border.into();
    t.input = p.border_strong.into();
    t.ring = p.accent.into();
    t.primary = p.accent.into();
    t.primary_foreground = p.accent_fg.into();
    t.secondary = p.bg_elevated.into();
    t.secondary_foreground = p.text_primary.into();
    t.muted = p.bg_elevated.into();
    t.muted_foreground = p.text_muted.into();
    t.accent = p.bg_hover.into();
    t.accent_foreground = p.text_primary.into();
    t.popover = p.bg_card.into();
    t.popover_foreground = p.text_primary.into();
    t.danger = p.red.into();
    t.danger_foreground = hex(0xFFFFFF).into();
    t.success = p.green.into();
    t.success_foreground = hex(0xFFFFFF).into();
    t.warning = p.amber.into();
    t.warning_foreground = hex(0x0F172A).into();
    t.info = p.accent.into();
    t.info_foreground = p.accent_fg.into();
    t.title_bar = p.bg_chrome.into();
    t.title_bar_border = p.border.into();
    t.status_bar = p.bg_chrome.into();
    t.status_bar_border = p.border.into();
    t.sidebar = p.bg_chrome.into();
    t.sidebar_accent = p.accent_soft.into();
    t.sidebar_accent_foreground = p.accent.into();
    t.table = p.bg_card.into();
    t.table_head = p.bg_elevated.into();
    t.table_hover = p.bg_hover.into();
    t.table_row_border = p.border.into();
    t.progress_bar = p.accent.into();
    t.switch = p.border_strong.into();
    t.switch_thumb = hex(0xFFFFFF).into();
    t.button_primary = p.accent.into();
    t.button_primary_foreground = p.accent_fg.into();
    t.button_primary_hover = p.accent_hover.into();
    t.button_primary_active = p.accent.into();

    cx.refresh_windows();
}
