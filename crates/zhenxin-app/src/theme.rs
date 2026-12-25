//! ZhenxinHex 视觉主题、按钮强调色预设与舒适/紧凑展示密度令牌。
//!
//! 保持深色与浅色底层画布、卡片、边框表面色不变；默认按钮强调色在深色模式下为象牙白、
//! 浅色模式下为战斗灰，并支持 6 组强调色预设与舒适/紧凑两档密度实时切换。

use crate::config::{AccentPreset, UiDensity};
use gpui::component::{Theme, ThemeMode};
use gpui::{px, App, Hsla, Rgba};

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

/// 强调色四元组（主色、柔和底色、悬停色、主按钮前景色）。
#[derive(Clone, Copy, Debug)]
pub struct AccentTokens {
    pub accent: Hsla,
    pub accent_soft: Hsla,
    pub accent_hover: Hsla,
    pub accent_fg: Hsla,
}

impl AccentTokens {
    /// 根据当前深浅外观与主题色预设计算按钮/强调色令牌。
    pub fn resolve(preset: AccentPreset, is_dark: bool) -> Self {
        match (preset, is_dark) {
            // 默认：深色模式使用象牙白，浅色模式使用战斗灰
            (AccentPreset::Default, true) => Self {
                accent: hex(0xF2EFE9),
                accent_soft: hexa(0xF2EFE9, 0.13),
                accent_hover: hex(0xFFFFFF),
                accent_fg: hex(0x0D131F),
            },
            (AccentPreset::Default, false) => Self {
                accent: hex(0x3F4856),
                accent_soft: hexa(0x3F4856, 0.12),
                accent_hover: hex(0x2E3642),
                accent_fg: hex(0xFFFFFF),
            },
            (AccentPreset::HextechGold, true) => Self {
                accent: hex(0xC8AA6E),
                accent_soft: hexa(0xC8AA6E, 0.15),
                accent_hover: hex(0xDCC28A),
                accent_fg: hex(0x0B0F17),
            },
            (AccentPreset::HextechGold, false) => Self {
                accent: hex(0x9A7B3E),
                accent_soft: hexa(0x9A7B3E, 0.13),
                accent_hover: hex(0x84672F),
                accent_fg: hex(0xFFFFFF),
            },
            (AccentPreset::TechBlue, true) => Self {
                accent: hex(0x38BDF8),
                accent_soft: hexa(0x38BDF8, 0.15),
                accent_hover: hex(0x7DD3FC),
                accent_fg: hex(0x08131E),
            },
            (AccentPreset::TechBlue, false) => Self {
                accent: hex(0x0284C7),
                accent_soft: hexa(0x0284C7, 0.12),
                accent_hover: hex(0x0369A1),
                accent_fg: hex(0xFFFFFF),
            },
            (AccentPreset::Emerald, true) => Self {
                accent: hex(0x10B981),
                accent_soft: hexa(0x10B981, 0.15),
                accent_hover: hex(0x34D399),
                accent_fg: hex(0x061712),
            },
            (AccentPreset::Emerald, false) => Self {
                accent: hex(0x059669),
                accent_soft: hexa(0x059669, 0.12),
                accent_hover: hex(0x047857),
                accent_fg: hex(0xFFFFFF),
            },
            (AccentPreset::Crimson, true) => Self {
                accent: hex(0xF43F5E),
                accent_soft: hexa(0xF43F5E, 0.15),
                accent_hover: hex(0xFB7185),
                accent_fg: hex(0xFFFFFF),
            },
            (AccentPreset::Crimson, false) => Self {
                accent: hex(0xE11D48),
                accent_soft: hexa(0xE11D48, 0.11),
                accent_hover: hex(0xBE123C),
                accent_fg: hex(0xFFFFFF),
            },
            (AccentPreset::Violet, true) => Self {
                accent: hex(0xA78BFA),
                accent_soft: hexa(0xA78BFA, 0.15),
                accent_hover: hex(0xC4B5FD),
                accent_fg: hex(0x120B24),
            },
            (AccentPreset::Violet, false) => Self {
                accent: hex(0x7C3AED),
                accent_soft: hexa(0x7C3AED, 0.11),
                accent_hover: hex(0x6D28D9),
                accent_fg: hex(0xFFFFFF),
            },
        }
    }
}

/// 舒适 / 紧凑模式下的全局字号、间距、行高与图标尺寸令牌。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DensityMetrics {
    pub is_compact: bool,
    pub fs_base: f32,
    pub fs_sm: f32,
    pub fs_xs: f32,
    pub fs_title: f32,
    pub fs_hero: f32,
    pub pad_card: f32,
    pub pad_page: f32,
    pub gap: f32,
    pub gap_sm: f32,
    pub row_py: f32,
    pub titlebar_h: f32,
    pub statusbar_h: f32,
    pub btn_py: f32,
    pub btn_px: f32,
    pub input_h: f32,
    pub radius: f32,
    pub radius_lg: f32,
    pub icon_champ: f32,
    pub icon_aug: f32,
    pub icon_item: f32,
}

impl DensityMetrics {
    pub fn for_density(density: UiDensity) -> Self {
        if density.is_compact() {
            Self {
                is_compact: true,
                fs_base: 12.5,
                fs_sm: 11.5,
                fs_xs: 11.0,
                fs_title: 14.0,
                fs_hero: 22.0,
                pad_card: 10.0,
                pad_page: 10.0,
                gap: 9.0,
                gap_sm: 5.0,
                row_py: 6.0,
                titlebar_h: 42.0,
                statusbar_h: 26.0,
                btn_py: 4.0,
                btn_px: 10.0,
                input_h: 28.0,
                radius: 4.0,
                radius_lg: 6.0,
                icon_champ: 32.0,
                icon_aug: 21.0,
                icon_item: 20.0,
            }
        } else {
            Self {
                is_compact: false,
                fs_base: 14.0,
                fs_sm: 12.5,
                fs_xs: 12.0,
                fs_title: 16.0,
                fs_hero: 28.0,
                pad_card: 16.0,
                pad_page: 16.0,
                gap: 14.0,
                gap_sm: 8.0,
                row_py: 10.0,
                titlebar_h: 48.0,
                statusbar_h: 30.0,
                btn_py: 6.0,
                btn_px: 13.0,
                input_h: 32.0,
                radius: 6.0,
                radius_lg: 8.0,
                icon_champ: 40.0,
                icon_aug: 26.0,
                icon_item: 24.0,
            }
        }
    }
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
    /// 按钮与交互主强调色（默认：深色象牙白 / 浅色战斗灰）。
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
    /// 棱彩海克斯高亮色。
    pub prismatic: Hsla,
    #[allow(dead_code)]
    pub prismatic_soft: Hsla,
    /// 白银海克斯高亮色。
    pub silver: Hsla,
    /// 蓝色阵营底色。
    pub blue_team_bg: Hsla,
    /// 红色阵营底色。
    pub red_team_bg: Hsla,
    /// 海克斯强化图标深色兜底背景（避免浅色主题下透明白色 PNG 不可见）。
    pub aug_bg_prismatic: Hsla,
    pub aug_bg_gold: Hsla,
    pub aug_bg_silver: Hsla,
    pub aug_bg_default: Hsla,
    /// 海克斯强化图标未加载时的深色底占位文字前景色。
    pub aug_fallback_fg: Hsla,
}

impl Palette {
    /// 根据解析后的深浅外观与主题色预设构建调色板（深浅底色保持不变）。
    pub fn for_mode(is_dark: bool, accent_preset: AccentPreset) -> Self {
        let mut p = if is_dark {
            Self::dark_base()
        } else {
            Self::light_base()
        };
        let a = AccentTokens::resolve(accent_preset, is_dark);
        p.accent = a.accent;
        p.accent_soft = a.accent_soft;
        p.accent_hover = a.accent_hover;
        p.accent_fg = a.accent_fg;
        p
    }

    fn dark_base() -> Self {
        let a = AccentTokens::resolve(AccentPreset::Default, true);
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
            accent: a.accent,
            accent_soft: a.accent_soft,
            accent_hover: a.accent_hover,
            accent_fg: a.accent_fg,
            blue: hex(0x3B82F6),
            blue_soft: hexa(0x3B82F6, 0.14),
            red: hex(0xE11D48),
            red_soft: hexa(0xE11D48, 0.14),
            green: hex(0x10B981),
            green_soft: hexa(0x10B981, 0.14),
            amber: hex(0xF59E0B),
            amber_soft: hexa(0xF59E0B, 0.16),
            prismatic: hex(0xE879F9),
            prismatic_soft: hexa(0xA855F7, 0.20),
            silver: hex(0x94A3B8),
            blue_team_bg: hexa(0x3B82F6, 0.08),
            red_team_bg: hexa(0xE11D48, 0.08),
            aug_bg_prismatic: hex(0x281736),
            aug_bg_gold: hex(0x2B2010),
            aug_bg_silver: hex(0x1B2433),
            aug_bg_default: hex(0x182130),
            aug_fallback_fg: hex(0xF1F5F9),
        }
    }

    fn light_base() -> Self {
        let a = AccentTokens::resolve(AccentPreset::Default, false);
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
            accent: a.accent,
            accent_soft: a.accent_soft,
            accent_hover: a.accent_hover,
            accent_fg: a.accent_fg,
            blue: hex(0x2563EB),
            blue_soft: hexa(0x2563EB, 0.11),
            red: hex(0xE11D48),
            red_soft: hexa(0xE11D48, 0.10),
            green: hex(0x059669),
            green_soft: hexa(0x059669, 0.11),
            amber: hex(0xB45309),
            amber_soft: hexa(0xB45309, 0.11),
            prismatic: hex(0xC026D3),
            prismatic_soft: hexa(0xC026D3, 0.13),
            silver: hex(0x64748B),
            blue_team_bg: hexa(0x2563EB, 0.08),
            red_team_bg: hexa(0xE11D48, 0.08),
            aug_bg_prismatic: hex(0x2C183D),
            aug_bg_gold: hex(0x33240F),
            aug_bg_silver: hex(0x243041),
            aug_bg_default: hex(0x222D3D),
            aug_fallback_fg: hex(0xF8FAFC),
        }
    }
}

/// 将 ZhenxinHex 配色、按钮主题色与密度参数同步应用到 `gpui-component` 全局主题。
pub fn apply_theme(is_dark: bool, accent: AccentPreset, density: UiDensity, cx: &mut App) {
    let mode = if is_dark {
        ThemeMode::Dark
    } else {
        ThemeMode::Light
    };
    Theme::change(mode, None, cx);
    let p = Palette::for_mode(is_dark, accent);
    let m = DensityMetrics::for_density(density);
    let theme = Theme::global_mut(cx);

    theme.radius = px(m.radius);
    theme.radius_lg = px(m.radius_lg);
    theme.font_size = px(m.fs_base);
    theme.mono_font_size = px((m.fs_base - 1.0).max(11.0));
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
