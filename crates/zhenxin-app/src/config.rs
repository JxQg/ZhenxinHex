//! 客户端本地配置与离线名单快照持久化。
//!
//! 配置文件默认保存在 `%APPDATA%\ZhenxinHex\config.json`（非 Windows 使用 `dirs::config_dir()`），
//! 离线名单快照保存在同目录 `roster-cache.json`，以便未联网或服务器暂不可达时仍可进行离线选人分组。

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use zhenxin_core::RosterResponse;

const APP_DIR_NAME: &str = "ZhenxinHex";
const CONFIG_FILE_NAME: &str = "config.json";
const ROSTER_CACHE_FILE_NAME: &str = "roster-cache.json";

pub const DEFAULT_RAIL_WIDTH: f32 = 236.0;
pub const MIN_RAIL_WIDTH: f32 = 188.0;
pub const MAX_RAIL_WIDTH: f32 = 360.0;
pub const DEFAULT_DOCK_WIDTH: f32 = 268.0;
pub const MIN_DOCK_WIDTH: f32 = 220.0;
pub const MAX_DOCK_WIDTH: f32 = 480.0;
pub const MIN_MAIN_STAGE_WIDTH: f32 = 420.0;

/// 界面主题偏好（支持跟随系统、深色、浅色）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    /// 跟随操作系统深浅模式自动切换。
    System,
    #[default]
    Dark,
    Light,
}

impl ThemePreference {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    /// 根据当前窗口/系统外观解析实际是否为深色模式。
    pub fn resolve_dark(self, appearance: gpui::WindowAppearance) -> bool {
        match self {
            Self::System => matches!(
                appearance,
                gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark
            ),
            Self::Dark => true,
            Self::Light => false,
        }
    }

    /// 循环切换主题偏好：跟随系统 -> 浅色 -> 深色 -> 跟随系统。
    pub fn cycled(self) -> Self {
        match self {
            Self::System => Self::Light,
            Self::Light => Self::Dark,
            Self::Dark => Self::System,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::System => "跟随系统",
            Self::Light => "浅色",
            Self::Dark => "深色",
        }
    }
}

/// 按钮与交互强调主题色预设（深浅底色保持不变）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccentPreset {
    /// 默认：浅色模式为战斗灰，深色模式为象牙白。
    #[default]
    Default,
    /// 海克斯金。
    HextechGold,
    /// 科技蓝。
    TechBlue,
    /// 翡翠绿。
    Emerald,
    /// 赤红。
    Crimson,
    /// 紫罗兰。
    Violet,
}

impl AccentPreset {
    pub const ALL: [Self; 6] = [
        Self::Default,
        Self::HextechGold,
        Self::TechBlue,
        Self::Emerald,
        Self::Crimson,
        Self::Violet,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "战斗灰 / 象牙白",
            Self::HextechGold => "海克斯金",
            Self::TechBlue => "科技蓝",
            Self::Emerald => "翡翠绿",
            Self::Crimson => "赤红",
            Self::Violet => "紫罗兰",
        }
    }
}

/// 界面展示密度模式（默认舒适：字号大、间距松弛）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UiDensity {
    #[default]
    Comfortable,
    Compact,
}

impl UiDensity {
    pub fn is_compact(self) -> bool {
        matches!(self, Self::Compact)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Comfortable => "舒适",
            Self::Compact => "紧凑",
        }
    }
}

/// ZhenxinHex 客户端持久化配置。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppConfig {
    /// 自建服务端基础地址，例如 `http://127.0.0.1:8787`。
    pub server_url: String,
    /// 访问令牌（Member 或 Admin Token）。
    pub api_token: String,
    /// 管理员服务器密钥（经服务端校验通过后才展示管理模块）。
    #[serde(default)]
    pub admin_token: String,
    /// 界面主题（默认深色）。
    pub theme: ThemePreference,
    /// 按钮与强调主题色预设（默认浅色战斗灰 / 深色象牙白）。
    #[serde(default)]
    pub accent: AccentPreset,
    /// 界面展示密度（默认舒适）。
    #[serde(default)]
    pub density: UiDensity,
    /// 是否在连接客户端、切号及对局结束时自动增量上传对局。
    pub auto_sync: bool,
    /// 连接 LOL 客户端时是否自动将当前账号加入名单。
    #[serde(default = "default_auto_enroll")]
    pub auto_enroll_self: bool,
    /// 关闭主窗口时是否最小化到系统托盘（否则直接退出）。
    pub minimize_to_tray: bool,
    /// 上传对局时携带的上传者备注名（留空则由客户端自动填入当前召唤师名）。
    pub uploader_name: String,
    /// 左侧服务器玩家列表栏宽度（px）。
    #[serde(default = "default_rail_width")]
    pub rail_width: f32,
    /// 右侧联动抽屉宽度（px）。
    #[serde(default = "default_dock_width")]
    pub dock_width: f32,
}

fn default_auto_enroll() -> bool {
    true
}

fn default_rail_width() -> f32 {
    DEFAULT_RAIL_WIDTH
}

fn default_dock_width() -> f32 {
    DEFAULT_DOCK_WIDTH
}

fn clamp_width(val: f32, default: f32, min: f32, max: f32) -> f32 {
    if val.is_finite() {
        val.clamp(min, max)
    } else {
        default
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            server_url: "http://127.0.0.1:8787".to_string(),
            api_token: String::new(),
            admin_token: String::new(),
            theme: ThemePreference::Dark,
            accent: AccentPreset::Default,
            density: UiDensity::Comfortable,
            auto_sync: true,
            auto_enroll_self: true,
            minimize_to_tray: true,
            uploader_name: String::new(),
            rail_width: DEFAULT_RAIL_WIDTH,
            dock_width: DEFAULT_DOCK_WIDTH,
        }
    }
}

impl AppConfig {
    /// 钳制侧栏宽度到安全区间，防止损坏配置或 NaN。
    pub fn sanitize_layout(&mut self) {
        self.rail_width = clamp_width(
            self.rail_width,
            DEFAULT_RAIL_WIDTH,
            MIN_RAIL_WIDTH,
            MAX_RAIL_WIDTH,
        );
        self.dock_width = clamp_width(
            self.dock_width,
            DEFAULT_DOCK_WIDTH,
            MIN_DOCK_WIDTH,
            MAX_DOCK_WIDTH,
        );
    }

    /// 返回规范化后的服务端地址（去除首尾空白及末尾 `/`）。
    pub fn normalized_server_url(&self) -> String {
        self.server_url.trim().trim_end_matches('/').to_string()
    }

    /// 判断是否已具备连接服务端的基础配置。
    #[allow(dead_code)]
    pub fn is_configured(&self) -> bool {
        !self.normalized_server_url().is_empty()
            && (!self.api_token.trim().is_empty() || !self.admin_token.trim().is_empty())
    }
}

/// 返回配置目录（优先 `%APPDATA%\ZhenxinHex`）。
pub fn app_config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(APP_DIR_NAME)
}

/// 返回 `config.json` 完整路径。
pub fn config_file_path() -> PathBuf {
    app_config_dir().join(CONFIG_FILE_NAME)
}

/// 返回 `roster-cache.json` 完整路径。
pub fn roster_cache_path() -> PathBuf {
    app_config_dir().join(ROSTER_CACHE_FILE_NAME)
}

/// 从磁盘读取配置，不存在或损坏时回退默认值。
pub fn load_config() -> AppConfig {
    let path = config_file_path();
    let Ok(raw) = fs::read_to_string(&path) else {
        return AppConfig::default();
    };
    match serde_json::from_str::<AppConfig>(&raw) {
        Ok(mut cfg) => {
            cfg.sanitize_layout();
            cfg
        }
        Err(err) => {
            tracing::warn!(
                "配置文件解析失败 ({}): {}，使用默认配置",
                path.display(),
                err
            );
            AppConfig::default()
        }
    }
}

/// 将配置原子性写入磁盘（先写临时文件再重命名）。
pub fn save_config(cfg: &AppConfig) -> Result<(), String> {
    let dir = app_config_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建配置目录失败: {e}"))?;
    let path = config_file_path();
    let tmp = path.with_extension("json.tmp");
    let json = serde_json::to_string_pretty(cfg).map_err(|e| format!("序列化配置失败: {e}"))?;
    fs::write(&tmp, json).map_err(|e| format!("写入配置临时文件失败: {e}"))?;
    if let Err(err) = fs::rename(&tmp, &path) {
        // Windows 覆盖已存在文件时若 rename 失败则尝试直接写入。
        fs::write(
            &path,
            fs::read(&tmp).map_err(|e| format!("读取临时文件失败: {e}"))?,
        )
        .map_err(|e| format!("写入配置文件失败: {e}"))?;
        let _ = fs::remove_file(&tmp);
        tracing::debug!("重命名配置文件回退直写: {err}");
    }
    Ok(())
}

/// 按服务端隔离的离线名单快照包装。
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CachedRosterEnvelope {
    server_url: String,
    roster: RosterResponse,
}

fn normalize_server_key(server_url: &str) -> String {
    server_url.trim().trim_end_matches('/').to_string()
}

/// 读取指定服务端对应的本地离线名单快照（不匹配时不串读其他服务端）。
pub fn load_roster_cache(server_url: &str) -> Option<RosterResponse> {
    let key = normalize_server_key(server_url);
    if key.is_empty() {
        return None;
    }
    let raw = fs::read_to_string(roster_cache_path()).ok()?;
    let env: CachedRosterEnvelope = serde_json::from_str(&raw).ok()?;
    if normalize_server_key(&env.server_url) == key {
        Some(env.roster)
    } else {
        None
    }
}

/// 保存绑定到服务端地址的本地离线名单快照，供离线分组选人使用。
pub fn save_roster_cache(server_url: &str, roster: &RosterResponse) -> Result<(), String> {
    let key = normalize_server_key(server_url);
    if key.is_empty() {
        return Ok(());
    }
    let dir = app_config_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("创建配置目录失败: {e}"))?;
    let path = roster_cache_path();
    let tmp = path.with_extension("json.tmp");
    let env = CachedRosterEnvelope {
        server_url: key,
        roster: roster.clone(),
    };
    let json =
        serde_json::to_string_pretty(&env).map_err(|e| format!("序列化名单快照失败: {e}"))?;
    fs::write(&tmp, &json).map_err(|e| format!("写入名单快照临时文件失败: {e}"))?;
    if let Err(err) = fs::rename(&tmp, &path) {
        fs::write(&path, &json).map_err(|e| format!("写入名单快照失败: {e}"))?;
        let _ = fs::remove_file(&tmp);
        tracing::debug!("重命名名单快照回退直写: {err}");
    }
    Ok(())
}

/// 返回资产磁盘缓存目录路径（`%LOCALAPPDATA%\ZhenxinHex\cache\assets`）。
pub fn asset_cache_dir() -> PathBuf {
    dirs::cache_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(APP_DIR_NAME)
        .join("cache")
        .join("assets")
}

/// 统计磁盘缓存目录的总大小与文件数。
pub fn asset_cache_stats() -> (u64, usize) {
    let mut bytes = 0_u64;
    let mut count = 0_usize;
    let mut stack = vec![asset_cache_dir()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if let Ok(meta) = entry.metadata() {
                bytes = bytes.saturating_add(meta.len());
                count = count.saturating_add(1);
            }
        }
    }
    (bytes, count)
}

/// 清理磁盘缓存目录下的 PNG 图标文件。
pub fn clear_asset_cache() -> Result<(u64, usize), String> {
    let root = asset_cache_dir();
    if !root.is_dir() {
        return Ok((0, 0));
    }
    let (bytes, count) = asset_cache_stats();
    fs::remove_dir_all(&root).map_err(|e| format!("清理缓存目录失败: {e}"))?;
    Ok((bytes, count))
}
